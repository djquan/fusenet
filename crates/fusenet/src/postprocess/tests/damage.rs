//! Missing and corrupt articles, and what PAR2 does about them.

use std::fs;

use super::classes::{DOD2, PAYLOAD};
use super::obfuscated::{OBFUSCATED, hex_of};
use super::support::{
    Recorder, Rig, bad_slices, expected, failure, finished, fixture_dir, hashes, names, sha256_hex,
};
use crate::error::{JobError, RepairFailure};
use crate::events::{JobEvent, JobWarning};
use crate::options::PostProcess;
use crate::postprocess::{PostOutcome, Stage, Update};
use crate::report::UncoveredMissing;

/// The posted sizes of dod2-repair's files and the geometry the README states for them.
const ALPHA: usize = 150_000;
const BETA: usize = 70_000;
const GAMMA: usize = 30_000;
const SLICE: usize = 8_000;
const PART: usize = 10_000;

fn drop_parts(rig: &mut Rig, name: &str, length: usize, parts: &[usize]) {
    for &part in parts {
        rig.drop_bytes(name, (part - 1) * PART..(part * PART).min(length));
    }
}

fn slices(length: usize, parts: &[usize]) -> usize {
    bad_slices(length, SLICE, PART, parts).len()
}

/// Losing article 3 of alpha.bin and article 2 of beta.bin at 10000 bytes an article.
fn repairable(rig: &mut Rig) -> u32 {
    drop_parts(rig, "alpha.bin", ALPHA, &[3]);
    drop_parts(rig, "beta.bin", BETA, &[2]);
    (slices(ALPHA, &[3]) + slices(BETA, &[2])) as u32
}

#[test]
fn the_readme_geometry_gives_the_slices_it_states() {
    assert_eq!(bad_slices(ALPHA, SLICE, PART, &[3]), [2, 3]);
    assert_eq!(bad_slices(BETA, SLICE, PART, &[2]), [1, 2]);
    assert_eq!(bad_slices(ALPHA, SLICE, PART, &[3, 4]), [2, 3, 4]);
    assert_eq!(bad_slices(GAMMA, SLICE, PART, &[1]), [0, 1]);
    assert_eq!(slices(ALPHA, &(1..=15).collect::<Vec<_>>()), 19);
}

#[test]
fn dropped_articles_are_repaired_and_the_result_is_byte_identical() {
    let mut rig = Rig::new("repair");
    rig.add_case(DOD2);
    let lost = repairable(&mut rig);
    assert_eq!(lost, 4);
    let (outcome, recorder) = rig.run(PostProcess::Unpack);
    let done = finished(outcome);
    assert_eq!(hashes(&done.results), expected(DOD2));
    assert_eq!(recorder.stages(), [Stage::Verify, Stage::Repair]);
    assert!(recorder.events().contains(&JobEvent::RepairPlanned {
        blocks_needed: 4,
        blocks_available: 15,
    }));
    assert_eq!(done.report.damaged_files, 2);
    let repaired = done.report.repaired.unwrap();
    assert_eq!(repaired.slices_repaired, 4);
    assert_eq!(repaired.files_touched, 2);
    let fractions = recorder.fractions();
    assert!(
        fractions.iter().all(|(_, f)| f.last() == Some(&1.0)),
        "{fractions:?}"
    );
    assert_eq!(rig.left_in_files(&done), PAYLOAD);
}

/// Repair reads every file of the set and not only the damaged ones. A fraction that reaches 1
/// before the end is the last the observer is asked, so a cancel after it went unheard.
#[test]
fn a_repair_says_it_is_whole_only_once_the_files_are() {
    let mut rig = Rig::new("repair-fraction");
    rig.add_case(DOD2);
    drop_parts(&mut rig, "gamma.txt", GAMMA, &[2]);
    let lost = rig.work.files.join("gamma.txt");
    let hash_at_one = std::sync::Mutex::new(None);
    let repairing = std::sync::atomic::AtomicBool::new(false);
    let observe = |update: Update| {
        match update {
            Update::Stage(stage) => {
                repairing.store(stage == Stage::Repair, std::sync::atomic::Ordering::Relaxed);
            }
            Update::Fraction(1.0) if repairing.load(std::sync::atomic::Ordering::Relaxed) => {
                hash_at_one
                    .lock()
                    .unwrap()
                    .get_or_insert_with(|| sha256_hex(&fs::read(&lost).unwrap()));
            }
            _ => {}
        }
        true
    };
    finished(rig.processor(PostProcess::Unpack).run(&observe));
    assert_eq!(
        hash_at_one.into_inner().unwrap().as_ref(),
        expected(DOD2).get("gamma.txt")
    );
}

#[test]
fn a_flipped_byte_nobody_reported_is_found_by_content() {
    let mut rig = Rig::new("flip");
    rig.add_case(DOD2);
    rig.flip_byte("alpha.bin", 77_777);
    let done = finished(rig.run(PostProcess::Unpack).0);
    assert_eq!(hashes(&done.results), expected(DOD2));
    assert_eq!(done.report.repaired.unwrap().slices_repaired, 1);
}

#[test]
fn a_file_that_never_arrived_is_rebuilt_whole_under_its_par2_name() {
    let mut rig = Rig::new("missing-file");
    rig.add_case_except(DOD2, &["beta.bin"]);
    let (outcome, recorder) = rig.run(PostProcess::Unpack);
    let done = finished(outcome);
    assert_eq!(hashes(&done.results), expected(DOD2));
    assert!(recorder.events().contains(&JobEvent::RepairPlanned {
        blocks_needed: 9,
        blocks_available: 15,
    }));
    assert_eq!(rig.left_in_files(&done), PAYLOAD);
}

#[test]
fn bytes_past_the_end_of_a_file_are_cut_off_without_any_recovery_block() {
    let mut rig = Rig::new("oversize");
    rig.add_case(DOD2);
    let path = rig.path("gamma.txt");
    let mut bytes = fs::read(&path).unwrap();
    bytes.extend_from_slice(b"trailing junk");
    fs::write(&path, bytes).unwrap();
    let done = finished(rig.run(PostProcess::Unpack).0);
    assert_eq!(hashes(&done.results), expected(DOD2));
    assert_eq!(done.report.repaired.unwrap().slices_repaired, 0);
}

#[test]
fn repair_mode_repairs_too_and_stops_there() {
    let mut rig = Rig::new("repair-mode");
    rig.add_case(DOD2);
    repairable(&mut rig);
    let (outcome, recorder) = rig.run(PostProcess::Repair);
    let done = finished(outcome);
    assert_eq!(hashes(&done.results), expected(DOD2));
    assert_eq!(recorder.stages(), [Stage::Verify, Stage::Repair]);
}

#[test]
fn verify_mode_reports_the_damage_and_changes_nothing() {
    let mut rig = Rig::new("verify-damaged");
    rig.add_case(DOD2);
    repairable(&mut rig);
    let before = fs::read(rig.path("alpha.bin")).unwrap();
    let (outcome, recorder) = rig.run(PostProcess::Verify);
    assert!(matches!(
        failure(outcome),
        JobError::Damaged {
            files: 2,
            blocks_needed: 4,
            blocks_available: 15
        }
    ));
    assert_eq!(recorder.stages(), [Stage::Verify]);
    assert_eq!(fs::read(rig.path("alpha.bin")).unwrap(), before);
    assert_eq!(rig.listing().len(), 8);
}

#[test]
fn a_recovery_block_with_valid_framing_and_wrong_data_fails_the_repair_it_would_have_ruined() {
    use md5::{Digest, Md5};
    let mut rig = Rig::new("bad-recovery");
    rig.add_case(DOD2);
    repairable(&mut rig);
    let path = rig.path("post.vol00+1.par2");
    let mut bytes = fs::read(&path).unwrap();
    let marker = b"PAR 2.0\0RecvSlic";
    let at = bytes
        .windows(marker.len())
        .position(|window| window == marker)
        .unwrap()
        - 48;
    let length = u64::from_le_bytes(bytes[at + 8..at + 16].try_into().unwrap()) as usize;
    bytes[at + length - 5] ^= 0xff;
    let md5 = Md5::digest(&bytes[at + 32..at + length]);
    bytes[at + 16..at + 32].copy_from_slice(&md5);
    fs::write(&path, bytes).unwrap();
    let before = rig.listing();
    let error = failure(rig.run(PostProcess::Unpack).0);
    assert!(
        matches!(
            error,
            JobError::RepairFailed {
                reason: RepairFailure::BadRecoveryData { .. }
            }
        ),
        "{error:?}"
    );
    assert_eq!(
        rig.listing(),
        before,
        "nothing is deleted when repair fails"
    );
}

/// Downloads the index and the 1-block volume, and leaves the others to be asked for.
fn lean(rig: &mut Rig) {
    for name in ["post.par2", "post.vol00+1.par2"]
        .into_iter()
        .chain(PAYLOAD)
    {
        rig.add(DOD2, name);
    }
    rig.skip(DOD2, "post.vol01+2.par2", 2);
    rig.skip(DOD2, "post.vol03+4.par2", 4);
    rig.skip(DOD2, "post.vol07+8.par2", 8);
}

#[test]
fn skipped_volumes_are_asked_for_the_cheapest_way_and_repair_resumes_when_they_arrive() {
    let mut rig = Rig::new("need-volumes");
    lean(&mut rig);
    repairable(&mut rig);
    let recorder = super::support::Recorder::default();
    let mut processor = rig.processor(PostProcess::Unpack);
    let outcome = processor.run(&recorder.observer()).unwrap();
    let PostOutcome::NeedRecoveryVolumes { volumes, shortfall } = outcome else {
        panic!("{outcome:?}");
    };
    assert_eq!(shortfall, 3);
    assert_eq!(volumes, [rig.skipped_named("post.vol03+4.par2")]);
    assert_eq!(recorder.stages(), [Stage::Verify], "no repair started");
    assert_eq!(rig.listing().len(), 5, "nothing was touched");

    processor.volumes_arrived(rig.deliver(&volumes), 100);
    let done = match processor.run(&recorder.observer()).unwrap() {
        PostOutcome::Finished(done) => done,
        other => panic!("{other:?}"),
    };
    assert_eq!(hashes(&done.results), expected(DOD2));
    assert_eq!(
        recorder.stages(),
        [Stage::Verify, Stage::Verify, Stage::Repair]
    );
    let planned: Vec<JobEvent> = recorder
        .events()
        .into_iter()
        .filter(|event| matches!(event, JobEvent::RepairPlanned { .. }))
        .collect();
    assert_eq!(
        planned,
        [JobEvent::RepairPlanned {
            blocks_needed: 4,
            blocks_available: 15
        }],
        "the plan is announced once however many rounds it takes"
    );
    assert_eq!(
        rig.left_in_files(&done),
        PAYLOAD,
        "the fetched volume is left out with the rest of the intermediates"
    );
}

/// Downloads only the payload: the index is lost, and every volume is left to be asked for.
fn index_lost(rig: &mut Rig) {
    for name in PAYLOAD {
        rig.add(DOD2, name);
    }
    rig.lose("post.par2", 1);
    rig.skip(DOD2, "post.vol03+4.par2", 4);
    rig.skip(DOD2, "post.vol00+1.par2", 1);
    rig.skip(DOD2, "post.vol01+2.par2", 2);
}

fn request(outcome: Result<PostOutcome, JobError>) -> (Vec<crate::ids::FileIndex>, u32) {
    match outcome.unwrap() {
        PostOutcome::NeedRecoveryVolumes { volumes, shortfall } => (volumes, shortfall),
        other => panic!("{other:?}"),
    }
}

#[test]
fn with_the_index_lost_the_smallest_volume_stands_in_and_repair_goes_on_from_there() {
    let mut rig = Rig::new("stand-in");
    index_lost(&mut rig);
    drop_parts(&mut rig, "alpha.bin", ALPHA, &[3]);
    let recorder = super::support::Recorder::default();
    let mut processor = rig.processor(PostProcess::Unpack);
    let (volumes, shortfall) = request(processor.run(&recorder.observer()));
    assert_eq!(volumes, [rig.skipped_named("post.vol00+1.par2")]);
    assert_eq!(shortfall, 1);
    assert!(
        recorder.events().is_empty(),
        "no warning while a volume may yet describe the set: {:?}",
        recorder.events()
    );

    processor.volumes_arrived(rig.deliver(&volumes), 100);
    let (volumes, shortfall) = request(processor.run(&recorder.observer()));
    assert_eq!(volumes, [rig.skipped_named("post.vol01+2.par2")]);
    assert_eq!(
        shortfall, 1,
        "the stand-in's block counts toward the 2 the hole needs"
    );

    processor.volumes_arrived(rig.deliver(&volumes), 100);
    let done = finished(processor.run(&recorder.observer()));
    assert_eq!(hashes(&done.results), expected(DOD2));
    assert_eq!(done.report.damaged_files, 1);
    assert_eq!(
        recorder.stages(),
        [Stage::Verify, Stage::Verify, Stage::Verify, Stage::Repair]
    );
}

#[test]
fn with_the_index_lost_and_no_volume_arriving_the_articles_alone_vouch_for_the_files() {
    let mut rig = Rig::new("no-stand-in");
    index_lost(&mut rig);
    let recorder = super::support::Recorder::default();
    let mut processor = rig.processor(PostProcess::Unpack);
    for name in [
        "post.vol00+1.par2",
        "post.vol01+2.par2",
        "post.vol03+4.par2",
    ] {
        let (volumes, _) = request(processor.run(&recorder.observer()));
        assert_eq!(volumes, [rig.skipped_named(name)], "the next smallest");
        processor.volumes_arrived(Vec::new(), 100);
    }
    let done = finished(processor.run(&recorder.observer()));
    assert_eq!(hashes(&done.results), expected(DOD2));
    assert!(recorder.events().is_empty(), "{:?}", recorder.events());

    let mut rig = Rig::new("no-stand-in-hole");
    index_lost(&mut rig);
    drop_parts(&mut rig, "alpha.bin", ALPHA, &[3]);
    let mut processor = rig.processor(PostProcess::Unpack);
    for total in [101, 103, 107] {
        request(processor.run(&recorder.observer()));
        processor.volumes_arrived(Vec::new(), total);
    }
    match processor.run(&recorder.observer()) {
        Err(JobError::Incomplete {
            missing_segments,
            total_segments,
            ..
        }) => assert_eq!(
            (missing_segments, total_segments),
            (1, 107),
            "the total counts the volumes the job went on to fetch"
        ),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_par2_file_is_read_once_however_many_rounds_the_stand_in_search_takes() {
    let mut rig = Rig::new("read-once");
    index_lost(&mut rig);
    let noise = rig.add_bytes("noise.par2", &[7; 4096]);
    let recorder = super::support::Recorder::default();
    let mut processor = rig.processor(PostProcess::Unpack);
    let (volumes, _) = request(processor.run(&recorder.observer()));
    assert_eq!(volumes, [rig.skipped_named("post.vol00+1.par2")]);

    fs::remove_file(&noise).unwrap();
    processor.volumes_arrived(rig.deliver(&volumes), 100);
    let done = finished(processor.run(&recorder.observer()));
    assert_eq!(
        hashes(&done.results),
        expected(DOD2),
        "the second round reads only the volume that arrived, not the file the first read"
    );
}

#[test]
fn in_a_post_that_hides_its_par2_names_a_lost_file_whose_name_gives_no_clue_counts_only_if_the_set_lacks_it()
 {
    let mut rig = Rig::new("obfuscated-index-lost");
    let index = hex_of(OBFUSCATED, "post.par2");
    rig.add_case_except(OBFUSCATED, &[index.as_str()]);
    rig.lose_sized(&index, 1, 1_600);
    let (outcome, recorder) = rig.run(PostProcess::Unpack);
    let done = finished(outcome);
    assert_eq!(
        hashes(&done.results),
        expected(OBFUSCATED),
        "every file of the set is here, so the absent one may be a PAR2 file of it"
    );
    let likely_index = UncoveredMissing {
        files: 1,
        segments: 1,
        likely_index: true,
    };
    assert_eq!(done.report.uncovered_missing, Some(likely_index));
    assert_eq!(
        warnings(&recorder),
        [JobWarning::UncoveredSegmentsMissing(likely_index)]
    );

    let mut rig = Rig::new("obfuscated-member-lost");
    let alpha = hex_of(OBFUSCATED, "alpha.bin");
    rig.add_case_except(OBFUSCATED, &[alpha.as_str()]);
    rig.lose(&alpha, 15);
    match failure(rig.run(PostProcess::Unpack).0) {
        JobError::Unrepairable { needed, available } => assert_eq!((needed, available), (19, 15)),
        other => panic!("{other:?}"),
    }

    let mut rig = Rig::new("named-extra-lost");
    rig.add_case(DOD2);
    rig.lose("extra.nfo", 2);
    match failure(rig.run(PostProcess::Unpack).0) {
        JobError::Incomplete {
            missing_segments, ..
        } => assert_eq!(missing_segments, 2, "a file named as payload is missing"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_lost_file_whose_name_gives_no_clue_is_called_the_likely_index_only_when_no_index_came_and_it_is_small()
 {
    let index = hex_of(OBFUSCATED, "post.par2");
    let smallest_volume = fs::metadata(fixture_dir(DOD2).join("post.vol00+1.par2"))
        .unwrap()
        .len();
    let run = |name: &str, absent: Option<&str>, bytes: Option<u64>| {
        let mut rig = Rig::new(name);
        rig.add_case_except(OBFUSCATED, &absent.into_iter().collect::<Vec<_>>());
        let lost = absent.unwrap_or("0a1b2c");
        match bytes {
            Some(bytes) => rig.lose_sized(lost, 1, bytes),
            None => rig.lose(lost, 1),
        }
        finished(rig.run(PostProcess::Unpack).0)
            .report
            .uncovered_missing
            .unwrap()
            .likely_index
    };
    assert!(run(
        "as-small-as-a-volume",
        Some(&index),
        Some(smallest_volume)
    ));
    assert!(!run(
        "larger-than-a-volume",
        Some(&index),
        Some(smallest_volume + 1)
    ));
    assert!(
        !run("size-unknown", Some(&index), None),
        "the NZB gives no size for the lost file, so nothing says it is small"
    );
    assert!(
        !run("index-came", None, Some(1)),
        "the index arrived, so a lost file is not it"
    );
}

#[test]
fn in_a_post_that_hides_its_par2_names_lost_files_whose_names_give_no_clue_are_reported_with_a_warning()
 {
    let mut rig = Rig::new("nothing-extra-lost");
    rig.add_case(OBFUSCATED);
    rig.lose_sized("0a1b2c", 2, 20_000);
    rig.lose_sized("3d4e5f", 3, 30_000);
    let (outcome, recorder) = rig.run(PostProcess::Unpack);
    let done = finished(outcome);
    assert_eq!(hashes(&done.results), expected(OBFUSCATED));
    let uncovered = UncoveredMissing {
        files: 2,
        segments: 5,
        likely_index: false,
    };
    assert_eq!(done.report.uncovered_missing, Some(uncovered));
    assert_eq!(
        warnings(&recorder),
        [JobWarning::UncoveredSegmentsMissing(uncovered)]
    );

    let mut rig = Rig::new("nothing-absent");
    rig.add_case(OBFUSCATED);
    let (outcome, recorder) = rig.run(PostProcess::Unpack);
    assert_eq!(finished(outcome).report.uncovered_missing, None);
    assert_eq!(warnings(&recorder), []);
}

#[test]
fn a_member_named_as_payload_that_the_download_got_nothing_of_is_rebuilt_and_the_job_completes() {
    let mut rig = Rig::new("named-member-lost");
    rig.add_case_except(DOD2, &["beta.bin"]);
    rig.lose("beta.bin", 9);
    let done = finished(rig.run(PostProcess::Unpack).0);
    assert_eq!(hashes(&done.results), expected(DOD2));
}

fn warnings(recorder: &Recorder) -> Vec<JobWarning> {
    recorder
        .events()
        .into_iter()
        .filter_map(|event| match event {
            JobEvent::Warning(warning) => Some(warning),
            _ => None,
        })
        .collect()
}

#[test]
fn a_lost_member_the_nzb_names_in_another_case_is_rebuilt_and_paired_by_that_name() {
    let mut rig = Rig::new("member-lost-other-case");
    rig.add_case_except(DOD2, &["beta.bin"]);
    rig.lose("Beta.bin", 9);
    let done = finished(rig.run(PostProcess::Unpack).0);
    assert_eq!(hashes(&done.results), expected(DOD2));

    let mut rig = Rig::new("member-lost-other-case-beside-extra");
    rig.add_case_except(DOD2, &["beta.bin"]);
    rig.lose("extra.nfo", 2);
    rig.lose("BETA.BIN", 9);
    match failure(rig.run(PostProcess::Unpack).0) {
        JobError::Incomplete {
            missing_segments, ..
        } => assert_eq!(
            missing_segments, 2,
            "beta.bin was rebuilt in BETA.BIN's place, so only extra.nfo is missing"
        ),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_lost_member_whose_name_says_nothing_and_that_repair_rebuilds_is_no_cause_for_a_warning() {
    let mut rig = Rig::new("obfuscated-member-rebuilt");
    let beta = hex_of(OBFUSCATED, "beta.bin");
    rig.add_case_except(OBFUSCATED, &[beta.as_str()]);
    rig.lose(&beta, 9);
    let (outcome, recorder) = rig.run(PostProcess::Unpack);
    assert_eq!(hashes(&finished(outcome).results), expected(OBFUSCATED));
    assert_eq!(warnings(&recorder), []);

    let mut rig = Rig::new("named-post-unnamed-member-rebuilt");
    rig.add_case_except(DOD2, &["beta.bin"]);
    rig.lose("0b1c2d", 9);
    let (outcome, recorder) = rig.run(PostProcess::Unpack);
    assert_eq!(hashes(&finished(outcome).results), expected(DOD2));
    assert_eq!(warnings(&recorder), []);
}

#[test]
fn a_lost_file_named_like_a_member_that_arrived_whole_is_missing() {
    let mut rig = Rig::new("lost-namesake-of-intact-member");
    rig.add_case(DOD2);
    rig.lose("beta.bin", 3);
    match failure(rig.run(PostProcess::Unpack).0) {
        JobError::Incomplete {
            missing_segments, ..
        } => assert_eq!(missing_segments, 3),
        other => panic!("{other:?}"),
    }

    let mut rig = Rig::new("two-lost-namesakes-one-rebuilt");
    rig.add_case_except(DOD2, &["beta.bin"]);
    rig.lose("beta.bin", 9);
    rig.lose("beta.bin", 5);
    match failure(rig.run(PostProcess::Unpack).0) {
        JobError::Incomplete {
            missing_segments, ..
        } => assert_eq!(
            missing_segments, 5,
            "repair made one beta.bin, for the first"
        ),
        other => panic!("{other:?}"),
    }
}

#[test]
fn in_a_post_that_names_its_par2_files_a_lost_file_whose_name_says_nothing_is_missing() {
    let mut rig = Rig::new("named-post-readme-lost");
    rig.add_case(DOD2);
    rig.lose("README", 2);
    match failure(rig.run(PostProcess::Unpack).0) {
        JobError::Incomplete {
            missing_segments, ..
        } => assert_eq!(missing_segments, 2),
        other => panic!("{other:?}"),
    }
}

#[test]
fn of_two_volumes_whose_names_give_no_count_and_whose_sizes_are_guesses_the_smaller_comes_first() {
    let mut rig = Rig::new("guessed-pair");
    for name in PAYLOAD {
        rig.add(DOD2, name);
    }
    rig.add(DOD2, "post.par2");
    rig.skip_uncounted(DOD2, "post.vol07+8.par2");
    rig.skip_uncounted(DOD2, "post.vol01+2.par2");
    for skipped in &mut rig.skipped {
        skipped.size_guessed = true;
    }
    drop_parts(&mut rig, "alpha.bin", ALPHA, &[3]);
    let recorder = Recorder::default();
    let mut processor = rig.processor(PostProcess::Unpack);
    let (volumes, shortfall) = request(processor.run(&recorder.observer()));
    assert_eq!(volumes, [rig.skipped_named("post.vol01+2.par2")]);
    assert_eq!(shortfall, 2);

    processor.volumes_arrived(rig.deliver(&volumes), 100);
    let done = finished(processor.run(&recorder.observer()));
    assert_eq!(hashes(&done.results), expected(DOD2));
}

#[test]
fn a_volume_whose_name_gives_no_count_offers_what_its_size_allows_until_it_is_read() {
    let mut rig = Rig::new("uncounted");
    for name in PAYLOAD {
        rig.add(DOD2, name);
    }
    rig.add(DOD2, "post.par2");
    for name in [
        "post.vol00+1.par2",
        "post.vol01+2.par2",
        "post.vol03+4.par2",
        "post.vol07+8.par2",
    ] {
        rig.skip_uncounted(DOD2, name);
    }
    drop_parts(&mut rig, "alpha.bin", ALPHA, &[3]);
    let recorder = super::support::Recorder::default();
    let mut processor = rig.processor(PostProcess::Unpack);
    let (volumes, shortfall) = request(processor.run(&recorder.observer()));
    assert_eq!(volumes, [rig.skipped_named("post.vol01+2.par2")]);
    assert_eq!(shortfall, 2);
    assert!(recorder.events().contains(&JobEvent::RepairPlanned {
        blocks_needed: 2,
        blocks_available: 15,
    }));

    processor.volumes_arrived(rig.deliver(&volumes), 100);
    let done = finished(processor.run(&recorder.observer()));
    assert_eq!(hashes(&done.results), expected(DOD2));
}

#[test]
fn a_volume_whose_name_gives_no_count_and_whose_nzb_size_is_a_guess_is_fetched_when_short() {
    let mut rig = Rig::new("guessed");
    for name in PAYLOAD {
        rig.add(DOD2, name);
    }
    rig.add(DOD2, "post.par2");
    rig.skip_uncounted(DOD2, "post.vol07+8.par2");
    rig.skipped[0].estimated_bytes = 1;
    rig.skipped[0].size_guessed = true;
    drop_parts(&mut rig, "alpha.bin", ALPHA, &[3]);
    let recorder = super::support::Recorder::default();
    let mut processor = rig.processor(PostProcess::Unpack);
    let (volumes, shortfall) = request(processor.run(&recorder.observer()));
    assert_eq!(volumes, [rig.skipped_named("post.vol07+8.par2")]);
    assert_eq!(shortfall, 2);

    processor.volumes_arrived(rig.deliver(&volumes), 100);
    let done = finished(processor.run(&recorder.observer()));
    assert_eq!(hashes(&done.results), expected(DOD2));
}

#[test]
fn a_volume_that_holds_fewer_blocks_than_its_size_promised_is_followed_by_the_next_volume_alone() {
    let mut rig = Rig::new("over-promised");
    for name in PAYLOAD {
        rig.add(DOD2, name);
    }
    rig.add(DOD2, "post.par2");
    for name in [
        "post.vol00+1.par2",
        "post.vol01+2.par2",
        "post.vol03+4.par2",
        "post.vol07+8.par2",
    ] {
        rig.skip_uncounted(DOD2, name);
    }
    // Room for two blocks of 8,000 bytes and their framing; the volume holds one.
    rig.skipped[0].estimated_bytes = 2 * (8_000 + 68);
    drop_parts(&mut rig, "alpha.bin", ALPHA, &[3]);
    let recorder = super::support::Recorder::default();
    let mut processor = rig.processor(PostProcess::Unpack);
    let (first, shortfall) = request(processor.run(&recorder.observer()));
    assert_eq!(first, [rig.skipped_named("post.vol00+1.par2")]);
    assert_eq!(shortfall, 2);

    processor.volumes_arrived(rig.deliver(&first), 100);
    let (second, shortfall) = request(processor.run(&recorder.observer()));
    assert_eq!(second, [rig.skipped_named("post.vol01+2.par2")]);
    assert_eq!(shortfall, 1, "the block the first volume did hold counts");

    processor.volumes_arrived(rig.deliver(&second), 100);
    let done = finished(processor.run(&recorder.observer()));
    assert_eq!(hashes(&done.results), expected(DOD2));
    let planned = recorder
        .events()
        .into_iter()
        .filter(|event| matches!(event, JobEvent::RepairPlanned { .. }))
        .count();
    assert_eq!(planned, 1);
}

#[test]
fn the_volumes_asked_for_are_the_cheapest_set_that_covers_the_shortfall() {
    let mut rig = Rig::new("cover");
    lean(&mut rig);
    drop_parts(&mut rig, "alpha.bin", ALPHA, &[3, 4]);
    drop_parts(&mut rig, "beta.bin", BETA, &[2]);
    drop_parts(&mut rig, "gamma.txt", GAMMA, &[1]);
    assert_eq!(
        slices(ALPHA, &[3, 4]) + slices(BETA, &[2]) + slices(GAMMA, &[1]),
        7
    );
    let outcome = rig.run(PostProcess::Unpack).0.unwrap();
    let PostOutcome::NeedRecoveryVolumes { volumes, shortfall } = outcome else {
        panic!("{outcome:?}");
    };
    assert_eq!(shortfall, 6);
    assert_eq!(
        volumes,
        [
            rig.skipped_named("post.vol01+2.par2"),
            rig.skipped_named("post.vol03+4.par2")
        ]
    );
}

#[test]
fn a_requested_volume_that_arrives_damaged_makes_the_processor_ask_again() {
    let mut rig = Rig::new("damaged-volume");
    lean(&mut rig);
    repairable(&mut rig);
    let recorder = super::support::Recorder::default();
    let mut processor = rig.processor(PostProcess::Unpack);
    let PostOutcome::NeedRecoveryVolumes { volumes, .. } =
        processor.run(&recorder.observer()).unwrap()
    else {
        panic!("expected a request");
    };
    assert_eq!(volumes, [rig.skipped_named("post.vol03+4.par2")]);

    let mut arrived = rig.deliver(&volumes);
    let bytes = fs::read(&arrived[0].path).unwrap();
    let mut hurt = bytes.clone();
    hurt[2_000..].fill(0);
    fs::write(&arrived[0].path, hurt).unwrap();
    arrived[0].missing_segments = 3;
    processor.volumes_arrived(arrived, 100);
    let PostOutcome::NeedRecoveryVolumes { volumes, shortfall } =
        processor.run(&recorder.observer()).unwrap()
    else {
        panic!("expected a second request");
    };
    assert_eq!(shortfall, 3, "the damaged volume added no blocks");
    assert_eq!(volumes, [rig.skipped_named("post.vol07+8.par2")]);

    processor.volumes_arrived(rig.deliver(&volumes), 100);
    match processor.run(&recorder.observer()).unwrap() {
        PostOutcome::Finished(done) => assert_eq!(hashes(&done.results), expected(DOD2)),
        other => panic!("{other:?}"),
    }
}

#[test]
fn more_damage_than_the_whole_post_can_repair_fails_with_exact_counts() {
    let mut rig = Rig::new("unrepairable");
    lean(&mut rig);
    drop_parts(&mut rig, "alpha.bin", ALPHA, &(1..=15).collect::<Vec<_>>());
    let before = rig.listing();
    let (outcome, recorder) = rig.run(PostProcess::Unpack);
    match failure(outcome) {
        JobError::Unrepairable { needed, available } => {
            assert_eq!((needed, available), (19, 15));
        }
        other => panic!("{other:?}"),
    }
    assert!(recorder.events().contains(&JobEvent::RepairPlanned {
        blocks_needed: 19,
        blocks_available: 15,
    }));
    assert_eq!(rig.listing(), before);
}

#[test]
fn when_every_volume_was_downloaded_the_counts_are_the_same() {
    let mut rig = Rig::new("unrepairable-full");
    rig.add_case(DOD2);
    drop_parts(&mut rig, "alpha.bin", ALPHA, &(1..=15).collect::<Vec<_>>());
    let error = failure(rig.run(PostProcess::Unpack).0);
    assert!(matches!(
        error,
        JobError::Unrepairable {
            needed: 19,
            available: 15
        }
    ));
}

#[test]
fn damage_one_block_beyond_the_post_is_unrepairable_and_exactly_the_post_is_not() {
    let mut rig = Rig::new("at-the-limit");
    rig.add_case(DOD2);
    let mut lost = 0;
    for part in [1, 4, 7, 10, 13] {
        lost += slices(ALPHA, &[part]);
    }
    assert_eq!(lost, 10);
    drop_parts(&mut rig, "alpha.bin", ALPHA, &[1, 4, 7, 10, 13]);
    let done = finished(rig.run(PostProcess::Unpack).0);
    assert_eq!(hashes(&done.results), expected(DOD2));
    assert_eq!(names(&done.results), PAYLOAD);
}

/// The segments an incomplete job lacks.
fn incomplete(outcome: Result<PostOutcome, JobError>) -> u32 {
    match failure(outcome) {
        JobError::Incomplete {
            missing_segments, ..
        } => missing_segments,
        other => panic!("{other:?}"),
    }
}

#[test]
fn in_a_post_that_hides_its_par2_names_a_lost_named_file_is_missing_wherever_the_nzb_lists_it() {
    let beta = hex_of(OBFUSCATED, "beta.bin");
    for order in [["extra.nfo", beta.as_str()], [beta.as_str(), "extra.nfo"]] {
        let mut rig = Rig::new(&format!("hidden-{}-first", order[0]));
        rig.add_case_except(OBFUSCATED, &[beta.as_str()]);
        for name in order {
            rig.lose(name, if name == "extra.nfo" { 2 } else { 9 });
        }
        assert_eq!(
            incomplete(rig.run(PostProcess::Unpack).0),
            2,
            "{order:?}: beta.bin was rebuilt in its hex name's place, so only extra.nfo is missing"
        );
    }
}

#[test]
fn in_a_post_that_names_its_par2_files_a_lost_named_file_is_missing_wherever_the_nzb_lists_it() {
    for order in [["extra.nfo", "0b1c2d"], ["0b1c2d", "extra.nfo"]] {
        let mut rig = Rig::new(&format!("named-{}-first", order[0]));
        rig.add_case_except(DOD2, &["beta.bin"]);
        for name in order {
            rig.lose(name, if name == "extra.nfo" { 2 } else { 9 });
        }
        assert_eq!(
            incomplete(rig.run(PostProcess::Unpack).0),
            2,
            "{order:?}: beta.bin was rebuilt in 0b1c2d's place, so only extra.nfo is missing"
        );
    }
}

#[test]
fn a_lost_file_the_nzb_lists_at_fewer_bytes_than_a_rebuilt_member_is_not_that_member() {
    let beta = hex_of(OBFUSCATED, "beta.bin");
    let mut rig = Rig::new("fake-extension-beside-small-hex");
    rig.add_case_except(OBFUSCATED, &[beta.as_str()]);
    rig.lose_sized("0a1b2c", 1, 1_600);
    rig.lose("beta.mkv", 9);
    let (outcome, recorder) = rig.run(PostProcess::Unpack);
    let done = finished(outcome);
    assert_eq!(hashes(&done.results), expected(OBFUSCATED));
    let uncovered = UncoveredMissing {
        files: 1,
        segments: 1,
        likely_index: false,
    };
    assert_eq!(
        warnings(&recorder),
        [JobWarning::UncoveredSegmentsMissing(uncovered)],
        "0a1b2c is too small to be beta.bin, so beta.mkv was, and 0a1b2c was likely a PAR2 file"
    );

    let mut rig = Rig::new("fake-extension-beside-hex-of-unknown-size");
    rig.add_case_except(OBFUSCATED, &[beta.as_str()]);
    rig.lose("0a1b2c", 1);
    rig.lose("beta.mkv", 9);
    assert_eq!(
        incomplete(rig.run(PostProcess::Unpack).0),
        9,
        "nothing tells them apart, so the file whose name says payload is the one missing"
    );

    let mut rig = Rig::new("fake-extension-beside-hex-as-large");
    rig.add_case_except(OBFUSCATED, &[beta.as_str()]);
    rig.lose_sized("0a1b2c", 1, BETA as u64);
    rig.lose("beta.mkv", 9);
    assert_eq!(incomplete(rig.run(PostProcess::Unpack).0), 9);
}

#[test]
fn each_rebuilt_member_stands_in_for_a_lost_file_large_enough_to_be_it() {
    let mut rig = Rig::new("two-members-two-stand-ins");
    rig.add_case_except(DOD2, &["beta.bin", "gamma.txt"]);
    rig.lose_sized("0b1c2d", 9, BETA as u64 + 2_000);
    rig.lose_sized("gamma.nfo", 4, GAMMA as u64 + 1_000);
    let done = finished(rig.run(PostProcess::Unpack).0);
    assert_eq!(
        hashes(&done.results),
        expected(DOD2),
        "only 0b1c2d is large enough to be beta.bin, so gamma.nfo was gamma.txt"
    );

    let mut rig = Rig::new("two-members-one-too-small");
    rig.add_case_except(DOD2, &["beta.bin", "gamma.txt"]);
    rig.lose_sized("0b1c2d", 9, BETA as u64 + 2_000);
    rig.lose_sized("extra.nfo", 2, GAMMA as u64 - 1);
    rig.lose("0d0e0f", 4);
    assert_eq!(
        incomplete(rig.run(PostProcess::Unpack).0),
        2,
        "extra.nfo is too small to be either member, so 0d0e0f was gamma.txt"
    );
}
