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
    PostProcess, Progress, Tuning,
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

/// Where the unpacker of set `set` of the job makes its files.
fn early(rig: &Rig, handle: &JobHandle, set: usize) -> PathBuf {
    rig.scratch
        .work()
        .join(handle.id().to_string())
        .join(format!("early-{set}"))
}

fn staging(rig: &Rig, handle: &JobHandle) -> PathBuf {
    early(rig, handle, 0)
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
            JobEvent::DirectUnpackDiscarded { reason, .. } => Some(*reason),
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
    /// For each set of the post in turn, the job's progress at the first moment its unpacker had
    /// begun on an entry.
    when_each_set_began: Vec<Option<Progress>>,
}

/// Runs the job on a slow server and looks, until the job is over, for the first file to appear
/// in its staging directory.
async fn watch(rig: &Rig, options: JobOptions) -> Course {
    watch_sets(rig, options, 1).await
}

/// Like [`watch`], for a post of `sets` sets: each has a directory of its own.
async fn watch_sets(rig: &Rig, options: JobOptions, sets: usize) -> Course {
    let handle = rig.engine.submit(rig.nzb(), options).await.unwrap();
    let events = handle.events();
    let progress = handle.progress();
    let staging = staging(rig, &handle);
    let directories: Vec<PathBuf> = (0..sets).map(|set| early(rig, &handle, set)).collect();
    let mut when_each_set_began: Vec<Option<Progress>> = vec![None; sets];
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
                    for (began, directory) in when_each_set_began.iter_mut().zip(&directories) {
                        if began.is_none() && files_under(directory) > 0 {
                            *began = Some(now());
                        }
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
        when_each_set_began,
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

/// Articles small enough that a volume of the stored fixture is 31 of them, so a volume takes the
/// four slow connections several rounds.
const SMALL_PART: usize = 2_000;

fn in_small_parts(case: &str) -> ArticleSource {
    ArticleSource::Files {
        files: read_dir_files(&e2e_dir(case)),
        part_size: SMALL_PART,
    }
}

#[tokio::test]
async fn a_volume_is_unpacked_while_its_own_articles_are_still_downloading() {
    // The server holds back the last article of the last volume, half sent if it is asked for,
    // until the unpacker has finished the entries that end in that volume before the held
    // bytes. A connection stuck on it then gives up and asks again.
    let case = "dod4-stored-multivolume";
    let source = in_small_parts(case);
    let held = ids(&source, "archive.part4.rar").last().unwrap().clone();
    let holding = Faults {
        stall: [held.clone()].into(),
        ..slow()
    };
    let mut tuning = Tuning::quick();
    tuning.read_idle_timeout = Duration::from_secs(3);
    tuning.stall_limit = Duration::from_secs(30);
    let farm = Farm::start(source, vec![holding], 4, tuning).await;
    let handle = farm
        .engine
        .submit(
            farm.nzb(),
            JobOptions {
                post_process: PostProcess::Unpack,
                ..farm.options()
            },
        )
        .await
        .unwrap();
    let job = farm.scratch.work().join(handle.id().to_string());
    // movie.bin ends early in the last volume and readme.txt follows it.
    until("two entries to be finished", || {
        files_under_except_scratch(&job.join("early-0")) >= 2
    })
    .await;
    let volume_was_whole = job.join("files/archive.part4.rar").exists();
    let asked_while_held = farm.asked(0, &held);
    farm.servers[0].set_faults(slow());
    let report = patiently(handle.wait()).await.unwrap();

    assert!(!volume_was_whole);
    assert!(
        asked_while_held <= 1,
        "the held article was at most asked for, and never given"
    );
    assert!(report.direct_unpack);
    assert!(report.missing.is_empty());
    for (name, hash) in &expected(&e2e_dir(case)) {
        assert_eq!(&sha256_file(&farm.output(name)), hash, "{name}");
    }
}

#[tokio::test]
async fn an_article_lost_from_a_volume_being_read_discards_the_set_and_the_output_is_right() {
    let case = "dod4-stored-multivolume";
    let source = in_small_parts(case);
    let late = ids(&source, "archive.part1.rar")[20].clone();
    for faults in [
        Faults {
            missing: [late.clone()].into(),
            ..slow()
        },
        Faults {
            corrupt: [late.clone()].into(),
            ..slow()
        },
    ] {
        let rig = Rig::start(source.clone(), faults, false, 4).await;
        let course = watch(&rig, rig.options(PostProcess::Unpack)).await;
        assert_before_the_end(&course.when_unpacked, "the first volume was being read");
        let report = course.result.unwrap();
        assert_eq!(started(&course.events), ["archive.part1.rar"]);
        assert_eq!(
            discarded(&course.events),
            [DirectUnpackDiscard::DamagedVolume]
        );
        assert!(!report.direct_unpack);
        assert_eq!(report.damaged_files, 1);
        assert!(report.repair.is_some());
        assert_output_is(&rig, &expected(&e2e_dir(case)));
    }
}

#[tokio::test]
async fn bytes_another_server_writes_again_after_they_were_read_discard_the_set() {
    // The primary server's article names another file, so the article is the odd one out when
    // its volume is whole, and the backup's copy is written over it. Its bytes are the same, but
    // the unpacker cannot know that.
    let case = "dod4-stored-multivolume";
    let source = in_small_parts(case);
    let odd = ids(&source, "archive.part1.rar")[1].clone();
    let primary = Faults {
        wrong_name: [(odd.clone(), "other.bin".to_owned())].into(),
        ..slow()
    };
    let farm = Farm::start(source, vec![primary, slow()], 4, Tuning::quick()).await;
    let handle = farm
        .engine
        .submit(
            farm.nzb(),
            JobOptions {
                post_process: PostProcess::Unpack,
                ..farm.options()
            },
        )
        .await
        .unwrap();
    let events = handle.events();
    let report = patiently(handle.wait()).await.unwrap();
    let events = drain(events).await;
    assert_eq!(farm.asked(1, &odd), 1, "the backup wrote the article again");
    assert_eq!(started(&events), ["archive.part1.rar"]);
    assert_eq!(discarded(&events), [DirectUnpackDiscard::DamagedVolume]);
    assert!(!report.direct_unpack);
    let expected = expected(&e2e_dir(case));
    for (name, hash) in &expected {
        assert_eq!(&sha256_file(&farm.output(name)), hash, "{name}");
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

/// The files of an obfuscated fixture as a poster who hides names would post them, each under the
/// random name `mapping.txt` gives it: the volumes in order, with the PAR2 index after the first
/// `volumes_before_index` of them, then the PAR2 recovery volumes. Also what each real name was
/// changed to.
fn obfuscated(
    case: &str,
    volumes_before_index: usize,
) -> (ArticleSource, BTreeMap<String, String>) {
    let dir = e2e_dir(case);
    let mapping: BTreeMap<String, String> = std::fs::read_to_string(dir.join("mapping.txt"))
        .unwrap()
        .lines()
        .map(|line| {
            let (hidden, real) = line.split_once(' ').unwrap();
            (real.to_owned(), hidden.to_owned())
        })
        .collect();
    let (mut order, recovery): (Vec<&String>, Vec<&String>) = mapping
        .keys()
        .filter(|real| *real != "archive.par2")
        .partition(|real| real.ends_with(".rar"));
    order.insert(
        volumes_before_index,
        mapping.get_key_value("archive.par2").unwrap().0,
    );
    order.extend(recovery);
    let files = order
        .into_iter()
        .map(|real| {
            let hidden = &mapping[real];
            (hidden.clone(), std::fs::read(dir.join(hidden)).unwrap())
        })
        .collect();
    (source_of(files), mapping)
}

#[tokio::test]
async fn an_obfuscated_post_is_unpacked_while_its_last_volume_downloads() {
    let case = "dod3-obfuscated-rar";
    let (source, _) = obfuscated(case, 0);
    let rig = Rig::start(source, slow(), false, 4).await;
    let course = watch(&rig, rig.options(PostProcess::Unpack)).await;
    let report = assert_unpacked_early(&course, "archive.part1.rar", false);
    assert_eq!(report.extracted_files, 3);
    assert_eq!(report.damaged_files, 0);
    assert!(report.repair.is_none());
    assert_output_is(&rig, &expected(&e2e_dir(case)));
}

#[tokio::test]
async fn volumes_that_came_before_the_par2_data_are_matched_when_it_arrives_and_the_set_is_unpacked_early()
 {
    // Two volumes are down before anything says what they are, and two more come after.
    let case = "dod3-obfuscated-rar";
    let (source, _) = obfuscated(case, 2);
    let rig = Rig::start(source, slow(), false, 4).await;
    let course = watch(&rig, rig.options(PostProcess::Unpack)).await;
    let report = assert_unpacked_early(&course, "archive.part1.rar", false);
    assert_eq!(report.extracted_files, 3);
    assert_output_is(&rig, &expected(&e2e_dir(case)));
}

#[tokio::test]
async fn an_obfuscated_post_whose_par2_data_comes_last_is_unpacked_with_the_same_files() {
    // The volumes are all down before anything says what they are. Matching them afterwards
    // is not a different way to a different result, whether or not it comes in time to use.
    let case = "dod3-obfuscated-rar";
    let (source, _) = obfuscated(case, 4);
    let rig = Rig::start(source, slow(), false, 4).await;
    let (result, events) = rig.run_observed(PostProcess::Unpack).await;
    let report = result.unwrap();
    assert_eq!(report.extracted_files, 3);
    assert_eq!(report.damaged_files, 0);
    assert_eq!(
        started(&events).len() as u32,
        u32::from(report.direct_unpack)
    );
    assert!(discarded(&events).is_empty());
    assert_output_is(&rig, &expected(&e2e_dir(case)));
}

#[tokio::test]
async fn an_obfuscated_post_with_a_damaged_volume_is_repaired_and_unpacked_after_the_download() {
    let case = "dod3-obfuscated-rar";
    let (source, hidden) = obfuscated(case, 0);
    let lost = ids(&source, &hidden["archive.part3.rar"])[2].clone();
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
    assert_eq!(
        discarded(&events).len(),
        started(&events).len(),
        "whatever was begun was not used"
    );
    assert_output_is(&rig, &expected(&e2e_dir(case)));
}

/// A stored multi-volume set with its PAR2 data, and a second set, of compressed volumes with no
/// PAR2 data, named so that the two are different sets.
const SUBS: [&str; 3] = ["subs.part01.rar", "subs.part02.rar", "subs.part03.rar"];

fn two_sets() -> ArticleSource {
    let mut files = read_dir_files(&e2e_dir("dod4-stored-multivolume"));
    let subs = read_dir_files(&e2e_dir("dod9-rar5-compressed"));
    let (first, par2): (Vec<_>, Vec<_>) = files
        .drain(..)
        .partition(|(name, _)| !name.ends_with(".par2"));
    files.extend(first);
    for (from, to) in [
        "archive.part01.rar",
        "archive.part02.rar",
        "archive.part03.rar",
    ]
    .into_iter()
    .zip(SUBS)
    {
        let (_, bytes) = subs.iter().find(|(name, _)| name == from).unwrap();
        files.push((to.to_owned(), bytes.clone()));
    }
    files.extend(par2);
    source_of(files)
}

fn two_sets_expected() -> BTreeMap<String, [u8; 32]> {
    let mut want = expected(&e2e_dir("dod4-stored-multivolume"));
    want.extend(expected(&e2e_dir("dod9-rar5-compressed")));
    want
}

#[tokio::test]
async fn two_sets_of_one_post_are_each_unpacked_before_their_last_volume_arrives() {
    let rig = Rig::start(two_sets(), slow(), false, 4).await;
    let course = watch_sets(&rig, rig.options(PostProcess::Unpack), 2).await;
    let report = course.result.as_ref().unwrap().clone();
    assert_eq!(
        started(&course.events),
        ["archive.part1.rar", "subs.part01.rar"]
    );
    for (set, began) in course.when_each_set_began.iter().enumerate() {
        assert_before_the_end(began, &format!("an entry of set {set} was begun"));
    }
    assert!(discarded(&course.events).is_empty());
    assert!(report.direct_unpack);
    assert_eq!(report.extracted_files, 3 + 2);
    assert_eq!(report.damaged_files, 0);
    assert_output_is(&rig, &two_sets_expected());
}

#[tokio::test]
async fn a_damaged_volume_in_the_first_of_two_sets_sends_both_to_the_unpacking_after_the_download()
{
    // The second set is clean and is unpacked early, but the first set takes its paths after the
    // download, before the second's: unpacking every set after the download is what gives the
    // second set's files their paths.
    let source = two_sets();
    let lost = ids(&source, "archive.part3.rar")[2].clone();
    let faults = Faults {
        missing: [lost].into(),
        ..slow()
    };
    let rig = Rig::start(source, faults, false, 4).await;
    let course = watch_sets(&rig, rig.options(PostProcess::Unpack), 2).await;
    let report = course.result.as_ref().unwrap().clone();
    assert_before_the_end(
        &course.when_each_set_began[1],
        "an entry of the clean set was begun",
    );
    assert!(!report.direct_unpack, "no set's early files are used");
    assert_eq!(report.damaged_files, 1);
    assert!(report.repair.is_some());
    assert_eq!(report.extracted_files, 3 + 2);
    assert_eq!(
        discarded(&course.events),
        [
            DirectUnpackDiscard::DamagedVolume,
            DirectUnpackDiscard::EarlierSet
        ]
    );
    let named: Vec<String> = course
        .events
        .iter()
        .filter_map(|event| match event {
            JobEvent::DirectUnpackDiscarded { archive, .. } => Some(archive.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(named, ["archive.part1.rar", "subs.part01.rar"]);
    assert_output_is(&rig, &two_sets_expected());
}

#[tokio::test]
async fn a_set_that_cannot_be_repaired_fails_the_job_and_leaves_no_early_files_of_the_other() {
    let source = two_sets();
    let lost = ids(&source, "subs.part02.rar")[0].clone();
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
    let first = early(&rig, &handle, 0);
    let second = early(&rig, &handle, 1);
    until("the first set to be unpacked", || files_under(&first) > 0).await;
    assert!(matches!(
        patiently(handle.wait()).await,
        Err(JobError::Incomplete { .. })
    ));
    assert!(work.join("files").is_dir(), "the download is kept");
    assert!(
        !first.exists() && !second.exists(),
        "the unpacked copies are not left beside it"
    );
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
        passwords: vec![password_of(case)],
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
    for passwords in [vec!["not the password".to_owned()], Vec::new()] {
        let rig = Rig::start(fixture(case, &[]), slow(), false, 4).await;
        let options = JobOptions {
            passwords: passwords.clone(),
            ..rig.options(PostProcess::Unpack)
        };
        let handle = rig.engine.submit(rig.nzb(), options).await.unwrap();
        let id = handle.id();
        let events = handle.events();
        let error = patiently(handle.wait()).await.unwrap_err();
        if passwords.is_empty() {
            assert!(matches!(error, JobError::PasswordRequired), "{error:?}");
        } else {
            assert!(matches!(error, JobError::WrongPassword), "{error:?}");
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
            !work.join("early-0").exists() && !work.join("extracted").exists(),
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
        passwords: vec!["first guess".to_owned()],
        source_name: Some(format!("post{{{{{right}}}}}.nzb")),
        ..rig.options(PostProcess::Unpack)
    };
    let handle = rig.engine.submit(rig.nzb(), options).await.unwrap();
    let report = patiently(handle.wait()).await.unwrap();
    assert!(!report.direct_unpack);
    assert_eq!(report.extracted_files, 2);
    assert_output_is(&rig, &expected(&e2e_dir(case)));
}

#[tokio::test]
async fn the_callers_passwords_are_tried_in_order_and_a_later_one_opens_the_set() {
    let case = "dod5-password-data";
    let right = password_of(case);
    for direct_unpack in [true, false] {
        let rig = Rig::start(fixture(case, &[]), slow(), false, 4).await;
        let options = JobOptions {
            passwords: vec![
                "first guess".to_owned(),
                "second guess".to_owned(),
                right.clone(),
            ],
            direct_unpack,
            ..rig.options(PostProcess::Unpack)
        };
        let handle = rig.engine.submit(rig.nzb(), options).await.unwrap();
        let report = patiently(handle.wait()).await.unwrap();
        assert!(
            !report.direct_unpack,
            "the unpacker tries the first password only"
        );
        assert_eq!(report.extracted_files, 2);
        assert_output_is(&rig, &expected(&e2e_dir(case)));
    }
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
    let unpacked = work.join("early-0");
    until("an entry to be begun", || files_under(&unpacked) > 0).await;
    rig.engine.clone().shutdown().await;
    assert!(matches!(
        patiently(handle.wait()).await,
        Err(JobError::Interrupted { .. })
    ));
    assert!(work.is_dir());
    assert!(!work.join("early-0").exists() && !work.join("extracted").exists());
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
        .join("early-0");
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

#[tokio::test]
async fn a_job_stopped_while_a_volume_was_read_as_it_downloaded_is_finished_by_the_next_run() {
    // The first volume's last article is held, so the first run stops with that volume half
    // read. The next run finds the volume begun by another run and reads it only once it is
    // whole.
    let case = "dod4-stored-multivolume";
    let source = in_small_parts(case);
    let held = ids(&source, "archive.part1.rar").last().unwrap().clone();
    let holding = Faults {
        stall: [held.clone()].into(),
        ..slow()
    };
    let rig = Rig::start(source, holding, false, 4).await;
    let first = rig
        .engine
        .submit(rig.nzb(), rig.options(PostProcess::Unpack))
        .await
        .unwrap();
    let work = rig.scratch.work().join(first.id().to_string());
    until("an entry to be begun", || {
        files_under(&work.join("early-0")) > 0
    })
    .await;
    let volume_was_whole = work.join("files/archive.part1.rar").exists();
    rig.engine.clone().shutdown().await;
    let _ = patiently(first.wait()).await;
    assert!(!volume_was_whole);

    rig.server.set_faults(slow());
    let engine =
        fusenet::Engine::new(engine_config(&rig.server, false, rig.scratch.work(), 4)).unwrap();
    let handle = engine
        .submit(rig.nzb(), rig.options(PostProcess::Unpack))
        .await
        .unwrap();
    let events = handle.events();
    let report = patiently(handle.wait()).await.unwrap();
    let events = drain(events).await;
    assert!(report.resumed_segments > 0);
    assert!(report.missing.is_empty());
    assert_eq!(report.extracted_files, 3);
    assert!(discarded(&events).is_empty(), "{:?}", discarded(&events));
    assert!(report.direct_unpack);
    assert_output_is(&rig, &expected(&e2e_dir(case)));
}

/// The guard that stops the unpacker when the disk has too little room, on a disk that really has
/// too little: a RAM disk made with `hdiutil` and `newfs_hfs`, which a user can do on macOS
/// without privileges. Linux can make a small tmpfs only as root (or inside a user and mount
/// namespace), so this test is macOS's alone.
#[cfg(target_os = "macos")]
mod small_disk {
    use std::path::PathBuf;
    use std::process::Command;

    use super::*;

    /// A mounted filesystem of a few MiB that goes away with the value.
    struct RamDisk {
        device: String,
        mount: PathBuf,
        mounted: bool,
    }

    fn run(program: &str, args: &[&str]) -> String {
        let out = Command::new(program).args(args).output().unwrap();
        assert!(
            out.status.success(),
            "{program} {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    impl RamDisk {
        fn new(mib: u64) -> Self {
            let sectors = format!("ram://{}", mib * 2048);
            let attached = run("hdiutil", &["attach", "-nomount", &sectors]);
            let device = attached.split_whitespace().next().unwrap().to_owned();
            static COUNT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
            let mount = std::env::temp_dir().join(format!(
                "fusenet-ramdisk-{}-{}",
                std::process::id(),
                COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            ));
            let mut disk = Self {
                device,
                mount,
                mounted: false,
            };
            run("newfs_hfs", &["-v", "fusenet-test", &disk.device]);
            let _ = std::fs::remove_dir_all(&disk.mount);
            std::fs::create_dir_all(&disk.mount).unwrap();
            let target = disk.mount.to_string_lossy().into_owned();
            run("mount", &["-t", "hfs", &disk.device, &target]);
            disk.mounted = true;
            disk
        }
    }

    impl Drop for RamDisk {
        fn drop(&mut self) {
            if self.mounted {
                let _ = Command::new("umount")
                    .args(["-f", &self.mount.to_string_lossy()])
                    .output();
            }
            let _ = Command::new("hdiutil")
                .args(["detach", "-force", &self.device])
                .output();
            let _ = std::fs::remove_dir(&self.mount);
        }
    }

    async fn run_on(
        disk: &RamDisk,
        direct_unpack: bool,
    ) -> (Result<JobReport, JobError>, Vec<JobEvent>, PathBuf) {
        let source = fixture("dod4-stored-multivolume", &[]);
        let server = fusenet_testserver::TestServer::start(fusenet_testserver::ServerConfig {
            credentials: Some((USER.into(), PASSWORD.into())),
            faults: slow(),
            ..fusenet_testserver::ServerConfig::new(source.clone())
        })
        .await
        .unwrap();
        let work = disk.mount.join("work");
        let engine = fusenet::Engine::new(engine_config(&server, false, work.clone(), 4)).unwrap();
        let scratch = Scratch::new("small-disk");
        let rig = Rig {
            server,
            source,
            engine,
            scratch,
        };
        let options = JobOptions {
            direct_unpack,
            ..rig.options(PostProcess::Unpack)
        };
        let handle = rig.engine.submit(rig.nzb(), options).await.unwrap();
        let events = handle.events();
        let id = handle.id();
        let result = patiently(handle.wait()).await;
        let events = drain(events).await;
        assert_output_is_after(&rig, &result);
        (result, events, work.join(id.to_string()))
    }

    fn assert_output_is_after(rig: &Rig, result: &Result<JobReport, JobError>) {
        if result.is_ok() {
            assert_output_is(rig, &expected(&e2e_dir("dod4-stored-multivolume")));
        }
    }

    #[tokio::test]
    async fn on_a_disk_with_too_little_room_the_unpacker_stops_and_the_job_ends_as_it_would_without_it()
     {
        // Forty MiB is less than the 64 MiB the guard keeps free beside the rest of the download,
        // yet more than this post needs, so the submit-time check lets the job in and the
        // unpacker's first look at the disk stops it.
        let disk = RamDisk::new(40);
        let free = fs4::available_space(&disk.mount).unwrap();
        assert!(free < 64 << 20 && free > 8 << 20, "{free} bytes are free");

        let (result, events, work) = run_on(&disk, true).await;
        let report = result.unwrap();
        assert_eq!(started(&events), ["archive.part1.rar"]);
        assert_eq!(discarded(&events), [DirectUnpackDiscard::NoRoom]);
        assert!(!report.direct_unpack);
        assert_eq!(report.extracted_files, 3);
        assert!(!work.exists(), "a finished job removes its directory");

        let (plain, plain_events, _) = run_on(&disk, false).await;
        let plain = plain.unwrap();
        assert!(started(&plain_events).is_empty());
        assert_eq!(
            (
                plain.extracted_files,
                plain.extracted_bytes,
                plain.files.len()
            ),
            (
                report.extracted_files,
                report.extracted_bytes,
                report.files.len()
            ),
            "the job without the early unpack made the same files"
        );
    }
}
