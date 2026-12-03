//! Plain files, the modes, and the cases where PAR2 data is absent, unusable or not enough.

use std::fs;

use super::support::{Rig, expected, failure, finished, hashes, names};
use crate::error::{JobError, RepairFailure};
use crate::events::{JobEvent, JobWarning};
use crate::options::PostProcess;
use crate::postprocess::{NameSays, Stage};
use crate::state::JobState;

pub(super) const DOD2: &str = "e2e/dod2-repair";
pub(super) const PAYLOAD: [&str; 3] = ["alpha.bin", "beta.bin", "gamma.txt"];
pub(super) const PAR2: [&str; 5] = [
    "post.par2",
    "post.vol00+1.par2",
    "post.vol01+2.par2",
    "post.vol03+4.par2",
    "post.vol07+8.par2",
];

#[test]
fn a_clean_post_comes_out_byte_identical_and_loses_its_par2_files() {
    let mut rig = Rig::new("clean");
    rig.add_case(DOD2);
    let (outcome, recorder) = rig.run(PostProcess::Unpack);
    let done = finished(outcome);
    assert_eq!(hashes(&done.results), expected(DOD2));
    assert_eq!(names(&done.results), PAYLOAD);
    assert_eq!(done.removed.len(), PAR2.len());
    assert_eq!(
        rig.left_in_files(&done),
        PAYLOAD,
        "the intermediates are left out of the results, and wait for the job's directory to go"
    );
    assert_eq!(rig.listing().len(), PAYLOAD.len() + PAR2.len());
    assert_eq!(recorder.stages(), [Stage::Verify]);
    assert!(recorder.events().is_empty());
    assert_eq!(done.report.damaged_files, 0);
    assert!(done.report.repaired.is_none());
    let fractions = recorder.fractions();
    assert_eq!(fractions[0].1.last(), Some(&1.0), "verification ends at 1");
    assert!(fractions[0].1.windows(2).all(|pair| pair[0] <= pair[1]));
}

#[test]
fn download_only_does_not_look_at_the_files() {
    let mut rig = Rig::new("download-only");
    rig.add_case(DOD2);
    rig.flip_byte("alpha.bin", 5);
    let (outcome, recorder) = rig.run(PostProcess::DownloadOnly);
    let done = finished(outcome);
    let mut all: Vec<&str> = PAYLOAD.iter().chain(&PAR2).copied().collect();
    all.sort_unstable();
    assert_eq!(names(&done.results), all);
    assert!(done.removed.is_empty());
    assert!(recorder.updates().is_empty());
    assert_eq!(rig.listing(), all);
}

#[test]
fn verify_checks_every_file_and_keeps_all_of_them() {
    let mut rig = Rig::new("verify");
    rig.add_case(DOD2);
    let (outcome, recorder) = rig.run(PostProcess::Verify);
    let done = finished(outcome);
    assert_eq!(done.results.len(), PAYLOAD.len() + PAR2.len());
    assert!(done.removed.is_empty());
    assert_eq!(recorder.stages(), [Stage::Verify]);
}

#[test]
fn keeping_intermediates_puts_the_par2_files_among_the_results() {
    let mut rig = Rig::new("keep");
    rig.keep_intermediates = true;
    rig.add_case(DOD2);
    let done = finished(rig.run(PostProcess::Unpack).0);
    assert_eq!(done.results.len(), PAYLOAD.len() + PAR2.len());
    assert!(done.removed.is_empty());
    assert_eq!(rig.listing().len(), PAYLOAD.len() + PAR2.len());
}

#[test]
fn without_par2_files_the_articles_alone_vouch_for_the_files() {
    let mut rig = Rig::new("no-par2");
    rig.add_bytes("a.bin", b"alpha");
    rig.add_bytes("b.bin", b"beta");
    let done = finished(rig.run(PostProcess::Unpack).0);
    assert_eq!(names(&done.results), ["a.bin", "b.bin"]);
    assert!(done.removed.is_empty());
}

#[test]
fn without_par2_files_a_missing_article_makes_the_job_incomplete() {
    let mut rig = Rig::new("no-par2-missing");
    rig.add_bytes("a.bin", &[7; 100]);
    rig.drop_bytes("a.bin", 10..20);
    rig.drop_bytes("a.bin", 40..50);
    let error = failure(rig.run(PostProcess::Unpack).0);
    match error {
        JobError::Incomplete {
            missing_segments,
            total_segments,
            work_dir,
        } => {
            assert_eq!((missing_segments, total_segments), (2, 100));
            assert_eq!(work_dir, rig.work.root);
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(rig.listing(), ["a.bin"], "the partial file stays");
}

#[test]
fn a_par2_index_the_download_got_nothing_of_leaves_the_set_to_its_volumes() {
    let mut rig = Rig::new("index-absent");
    rig.add_case_except(DOD2, &["post.par2"]);
    rig.lose(1, NameSays::Par2);
    let done = finished(rig.run(PostProcess::Unpack).0);
    assert_eq!(hashes(&done.results), expected(DOD2));
    assert_eq!(done.report.damaged_files, 0);
    assert_eq!(done.removed.len(), PAR2.len() - 1);
}

#[test]
fn every_par2_file_the_download_got_nothing_of_costs_only_its_blocks() {
    let mut rig = Rig::new("all-par2-absent");
    rig.add_bytes("a.bin", &[3; 100]);
    for _ in PAR2 {
        rig.lose(4, NameSays::Par2);
    }
    let done = finished(rig.run(PostProcess::Unpack).0);
    assert_eq!(names(&done.results), ["a.bin"]);

    let mut rig = Rig::new("all-par2-absent-hole");
    rig.add_bytes("a.bin", &[3; 100]);
    rig.drop_bytes("a.bin", 0..10);
    rig.lose(4, NameSays::Par2);
    match failure(rig.run(PostProcess::Unpack).0) {
        JobError::Incomplete {
            missing_segments, ..
        } => assert_eq!(missing_segments, 1, "only the payload's own article counts"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_payload_file_the_download_got_nothing_of_is_incomplete_unless_repair_makes_it() {
    for name in [NameSays::Payload, NameSays::Nothing] {
        let mut rig = Rig::new("payload-absent");
        rig.add_bytes("a.bin", &[3; 100]);
        rig.lose(3, name);
        match failure(rig.run(PostProcess::Unpack).0) {
            JobError::Incomplete {
                missing_segments, ..
            } => assert_eq!(missing_segments, 3, "{name:?}"),
            other => panic!("{other:?}"),
        }
    }
}

#[test]
fn a_file_the_par2_set_does_not_describe_and_whose_article_is_missing_is_incomplete() {
    let mut rig = Rig::new("uncovered");
    rig.add_case(DOD2);
    rig.add_bytes("movie.nfo", &[9; 500]);
    rig.drop_bytes("movie.nfo", 0..100);
    let error = failure(rig.run(PostProcess::Unpack).0);
    assert!(matches!(
        error,
        JobError::Incomplete {
            missing_segments: 1,
            ..
        }
    ));
    assert_eq!(rig.listing().len(), PAYLOAD.len() + PAR2.len() + 1);
}

#[test]
fn a_file_the_par2_set_does_not_describe_is_a_result_when_nothing_is_missing() {
    let mut rig = Rig::new("extra-file");
    rig.add_case(DOD2);
    rig.add_bytes("movie.nfo", b"just text");
    let done = finished(rig.run(PostProcess::Unpack).0);
    assert_eq!(
        names(&done.results),
        ["alpha.bin", "beta.bin", "gamma.txt", "movie.nfo"]
    );
}

#[test]
fn par2_files_with_no_recovery_set_in_them_warn_and_leave_the_files_to_their_checksums() {
    let mut rig = Rig::new("junk-par2");
    rig.add_bytes("junk.par2", b"this is not a recovery set at all");
    rig.add_bytes("a.bin", &[1; 50]);
    let (outcome, recorder) = rig.run(PostProcess::Unpack);
    let done = finished(outcome);
    assert_eq!(names(&done.results), ["a.bin"]);
    assert_eq!(
        recorder.events(),
        [JobEvent::Warning(JobWarning::NoUsableRecoveryData)]
    );

    let mut rig = Rig::new("junk-par2-missing");
    rig.add_bytes("junk.par2", b"this is not a recovery set at all");
    rig.add_bytes("a.bin", &[1; 50]);
    rig.drop_bytes("a.bin", 0..10);
    assert!(matches!(
        failure(rig.run(PostProcess::Unpack).0),
        JobError::Incomplete { .. }
    ));
}

#[test]
fn par2_files_of_two_recovery_sets_are_refused_and_nothing_is_deleted() {
    let mut rig = Rig::new("two-sets");
    rig.add_case(DOD2);
    rig.add("e2e/dod4-stored-multivolume", "archive.par2");
    let before = rig.listing();
    let error = failure(rig.run(PostProcess::Unpack).0);
    assert!(matches!(
        error,
        JobError::RepairFailed {
            reason: RepairFailure::MultipleRecoverySets { sets: 2 }
        }
    ));
    assert_eq!(rig.listing(), before);
}

#[test]
fn a_par2_file_with_its_head_destroyed_still_counts_by_its_name() {
    let mut rig = Rig::new("par2-head");
    rig.add_case(DOD2);
    let volume = rig.path("post.vol03+4.par2");
    let mut bytes = fs::read(&volume).unwrap();
    bytes[..40].fill(0);
    fs::write(&volume, bytes).unwrap();
    let done = finished(rig.run(PostProcess::Unpack).0);
    assert_eq!(
        done.removed.len(),
        PAR2.len(),
        "it is an intermediate, not a result"
    );
    assert_eq!(names(&done.results), PAYLOAD);
}

/// A job downloads, then goes through each stage the processor starts, then completes. Every
/// step must be one the job's state machine allows.
fn assert_a_legal_path(stages: &[Stage]) {
    let mut state = JobState::Downloading;
    for stage in stages {
        let next = stage.state();
        assert!(state.can_become(next), "{state} to {next}");
        state = next;
    }
    assert!(
        state.can_become(JobState::Completed),
        "{state} to completed"
    );
}

#[test]
fn the_stages_the_processor_starts_are_always_a_path_the_job_state_machine_allows() {
    let scenarios = [
        ("clean", false, PostProcess::Unpack),
        ("verify", false, PostProcess::Verify),
        ("repair", true, PostProcess::Repair),
        ("unpack", true, PostProcess::Unpack),
        ("download-only", false, PostProcess::DownloadOnly),
    ];
    for (name, damaged, mode) in scenarios {
        let mut rig = Rig::new(name);
        rig.add_case(DOD2);
        if damaged {
            rig.flip_byte("alpha.bin", 100);
        }
        let (outcome, recorder) = rig.run(mode);
        finished(outcome);
        assert_a_legal_path(&recorder.stages());
    }
    let mut rig = Rig::new("rar-path");
    rig.add_case("e2e/dod4-stored-multivolume");
    rig.drop_bytes("archive.part1.rar", 100..200);
    let (outcome, recorder) = rig.run(PostProcess::Unpack);
    finished(outcome);
    assert_eq!(
        recorder.stages(),
        [Stage::Verify, Stage::Repair, Stage::Extract]
    );
    assert_a_legal_path(&recorder.stages());
}
