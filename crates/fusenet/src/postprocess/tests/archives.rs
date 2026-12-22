//! RAR sets: unpacking, passwords, and everything that must fail without losing a file.

use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use fusenet_rar::Unsupported;

use super::support::{
    Recorder, Rig, expected, failure, finished, fixture_dir, hashes, names, sha256_hex,
};
use crate::error::{ExtractFailure, JobError};
use crate::events::{JobEvent, JobWarning};
use crate::finish::publish_results;
use crate::options::PostProcess;
use crate::postprocess::{DirectPermits, PostProcessor, Stage, Update};
use crate::report::{ArchiveFormat, PackedArchive};

const STORED: &str = "e2e/dod4-stored-multivolume";
const PASSWORD: &str = "fusenet-test-pw";
const STORED_VOLUMES: [&str; 4] = [
    "archive.part1.rar",
    "archive.part2.rar",
    "archive.part3.rar",
    "archive.part4.rar",
];

fn extracted_dir(rig: &Rig) -> std::path::PathBuf {
    rig.work.root.join("extracted")
}

/// A failed job leaves every file where it was, and nothing of its own.
fn assert_untouched(rig: &Rig, before: &[String]) {
    assert_eq!(rig.listing(), before);
    assert!(
        !extracted_dir(rig).exists(),
        "the staging directory is removed"
    );
}

#[test]
fn verification_that_is_told_to_stop_ends_with_an_error_and_leaves_every_file_where_it_was() {
    let mut rig = Rig::new("stop-verify");
    rig.add_case(STORED);
    let before = rig.listing();
    let observe = |update: Update| !matches!(update, Update::Fraction(fraction) if fraction > 0.0);
    let outcome = rig.processor(PostProcess::Unpack).run(&observe);
    assert!(outcome.is_err(), "{outcome:?}");
    assert_untouched(&rig, &before);
}

#[test]
fn unpacking_that_is_told_to_stop_ends_with_an_error_and_removes_only_its_own_directory() {
    let mut rig = Rig::new("stop-extract");
    rig.add_case(STORED);
    let before = rig.listing();
    let unpacking = std::sync::atomic::AtomicBool::new(false);
    let observe = |update: Update| {
        match update {
            Update::Stage(Stage::Extract) => {
                unpacking.store(true, std::sync::atomic::Ordering::Relaxed)
            }
            Update::Fraction(fraction) if fraction > 0.0 => {
                return !unpacking.load(std::sync::atomic::Ordering::Relaxed);
            }
            _ => {}
        }
        true
    };
    let outcome = rig.processor(PostProcess::Unpack).run(&observe);
    assert!(outcome.is_err(), "{outcome:?}");
    assert_untouched(&rig, &before);
    assert!(unpacking.load(std::sync::atomic::Ordering::Relaxed));
    assert_eq!(
        rig.written.unpacked_bytes(),
        0,
        "what it unpacked is gone, and so is its count against the job's room"
    );
}

#[test]
fn unpacking_what_the_disk_cannot_hold_fails_before_it_writes() {
    // An entry declares 2^50 bytes, more than any disk has free, packed by method 3 into 10. It
    // comes after the stored set, whose files would otherwise be written first.
    let mut rig = Rig::new("no-room");
    rig.add_case(STORED);
    let mut bomb = b"Rar!\x1a\x07\x01\x00".to_vec();
    bomb.extend(rar5_block(1, &vint(0), None));
    bomb.extend(entry("huge.bin", 1 << 50, 3 << 7, b"ten bytes."));
    bomb.extend(rar5_block(5, &vint(0), None));
    rig.add_bytes("z.rar", &bomb);
    let before = rig.listing();
    let (outcome, recorder) = rig.run(PostProcess::Unpack);
    let error = failure(outcome);
    assert!(
        matches!(error, JobError::DiskFull { needed: Some(needed), .. } if needed > 1 << 50),
        "it says the room that both sets need: {error:?}"
    );
    assert_eq!(rig.written.unpacked_bytes(), 0);
    assert!(
        recorder
            .fractions()
            .iter()
            .filter(|(stage, _)| *stage == Stage::Extract)
            .all(|(_, fractions)| fractions.iter().all(|&fraction| fraction == 0.0)),
        "nothing was unpacked before the refusal"
    );
    assert_untouched(&rig, &before);
}

/// Runs only on `scripts/share-fs`, which `SIGUSR2` makes full, with `FUSENET_TEST_SHARE_FILLS` set:
/// the disk is full once the stage has begun.
#[test]
fn a_step_that_meets_a_full_disk_says_what_it_needs() {
    if std::env::var_os("FUSENET_TEST_SHARE_FILLS").is_none() {
        return;
    }
    let share = |signal: &str| {
        let served = std::env::var("SHARE_FS_PID").unwrap();
        let told = std::process::Command::new("kill")
            .args([signal, &served])
            .status();
        assert!(told.unwrap().success());
    };
    for (at, needs) in [(Stage::Repair, 70_000), (Stage::Extract, 224_000)] {
        let mut rig = Rig::new("full-share");
        if at == Stage::Repair {
            rig.add_case_except("e2e/dod2-repair", &["beta.bin"]);
        } else {
            rig.add_case(STORED);
        }
        let observe = |update: Update| {
            if matches!(update, Update::Stage(stage) if stage == at) {
                share("-USR2");
            }
            true
        };
        let error = failure(rig.processor(PostProcess::Unpack).run(&observe));
        share("-USR1");
        assert!(
            matches!(error, JobError::DiskFull { needed: Some(needed), .. } if needed == needs),
            "{at:?}: {error:?}"
        );
    }
}

#[test]
fn a_stored_multivolume_set_unpacks_and_its_volumes_and_par2_files_are_deleted() {
    let mut rig = Rig::new("stored");
    rig.add_case(STORED);
    let (outcome, recorder) = rig.run(PostProcess::Unpack);
    let done = finished(outcome);
    assert_eq!(hashes(&done.results), expected(STORED));
    assert_eq!(
        names(&done.results),
        ["movie.bin", "readme.txt", "sub/extra.bin"]
    );
    assert_eq!(done.removed.len(), 9);
    assert!(rig.left_in_files(&done).is_empty());
    assert_eq!(recorder.stages(), [Stage::Verify, Stage::Extract]);
    assert_eq!(done.report.extracted_files, 3);
    assert_eq!(done.report.extracted_bytes, 224_000);
    assert_eq!(
        rig.written.unpacked_bytes(),
        224_000,
        "the unpacked files take the room the job was promised for them"
    );
    for result in &done.results {
        assert!(result.path.starts_with(extracted_dir(&rig)), "{result:?}");
        assert!(result.path.is_file());
    }
    let extract = &recorder.fractions()[1];
    assert_eq!(extract.0, Stage::Extract);
    assert_eq!(extract.1.last(), Some(&1.0));
    assert!(extract.1.windows(2).all(|pair| pair[0] <= pair[1]));
}

#[test]
fn repair_mode_does_not_unpack_and_keeps_the_volumes_as_results() {
    let mut rig = Rig::new("repair-mode-rar");
    rig.add_case(STORED);
    let done = finished(rig.run(PostProcess::Repair).0);
    assert_eq!(
        names(&done.results),
        [
            "archive.part1.rar",
            "archive.part2.rar",
            "archive.part3.rar",
            "archive.part4.rar"
        ]
    );
    assert_eq!(done.removed.len(), 5, "only the PAR2 files");
    assert!(!extracted_dir(&rig).exists());
}

#[test]
fn a_comic_book_archive_is_a_result_as_it_is_and_is_not_unpacked() {
    let mut rig = Rig::new("cbr");
    rig.add_as("rar/rar5-stored", "archive.rar", "Comic 001 (2024).cbr");
    rig.add_as("rar/rar4-stored", "archive.rar", "Comic 002 (2024).CBR");
    let done = finished(rig.run(PostProcess::Unpack).0);
    assert_eq!(
        names(&done.results),
        ["Comic 001 (2024).cbr", "Comic 002 (2024).CBR"]
    );
    assert!(done.removed.is_empty());
    assert_eq!(done.report.extracted_files, 0);
    assert!(!extracted_dir(&rig).exists());
}

#[test]
fn keeping_intermediates_keeps_the_volumes_and_the_par2_files_beside_the_unpacked_files() {
    let mut rig = Rig::new("keep-rar");
    rig.keep_intermediates = true;
    rig.add_case(STORED);
    let done = finished(rig.run(PostProcess::Unpack).0);
    assert_eq!(done.results.len(), 3 + 4 + 5);
    assert!(done.removed.is_empty());
}

#[test]
fn a_damaged_volume_is_repaired_before_it_is_unpacked() {
    let mut rig = Rig::new("repair-then-unpack");
    rig.add_case(STORED);
    rig.drop_bytes("archive.part2.rar", 20_000..30_000);
    let (outcome, recorder) = rig.run(PostProcess::Unpack);
    let done = finished(outcome);
    assert_eq!(hashes(&done.results), expected(STORED));
    assert_eq!(
        recorder.stages(),
        [Stage::Verify, Stage::Repair, Stage::Extract]
    );
}

fn password_case(
    case: &str,
    password: Option<&str>,
) -> (Rig, Result<crate::postprocess::PostOutcome, JobError>) {
    let mut rig = Rig::new("password");
    rig.add_case(case);
    rig.passwords = password.into_iter().map(str::to_owned).collect();
    let outcome = rig.run(PostProcess::Unpack).0;
    (rig, outcome)
}

#[test]
fn a_password_protected_set_unpacks_with_the_password_in_either_encryption_mode() {
    for case in ["e2e/dod5-password-headers", "e2e/dod5-password-data"] {
        let recorded = fs::read_to_string(fixture_dir(case).join("password.txt")).unwrap();
        assert_eq!(recorded.trim_end(), PASSWORD);
        let (rig, outcome) = password_case(case, Some(PASSWORD));
        let done = finished(outcome);
        assert_eq!(hashes(&done.results), expected(case), "{case}");
        assert!(rig.left_in_files(&done).is_empty(), "{case}");
    }
}

#[test]
fn a_missing_password_is_reported_and_nothing_is_deleted_or_left_behind() {
    for case in ["e2e/dod5-password-headers", "e2e/dod5-password-data"] {
        let (rig, outcome) = password_case(case, None);
        assert!(
            matches!(failure(outcome), JobError::PasswordRequired),
            "{case}"
        );
        let mut before = rig.listing();
        before.sort();
        assert_eq!(before.len(), 6, "two volumes and four PAR2 files, {case}");
        assert!(!extracted_dir(&rig).exists());
    }
}

#[test]
fn a_wrong_password_is_reported_before_anything_is_deleted_or_published() {
    for case in ["e2e/dod5-password-headers", "e2e/dod5-password-data"] {
        let (rig, outcome) = password_case(case, Some("not the password"));
        assert!(
            matches!(failure(outcome), JobError::WrongPassword),
            "{case}"
        );
        assert_eq!(rig.listing().len(), 6, "{case}");
        assert!(!extracted_dir(&rig).exists());
    }
}

#[test]
fn compressed_rar5_and_solid_rar4_sets_unpack_natively() {
    for case in ["e2e/dod9-rar5-compressed", "e2e/dod9-rar4-solid"] {
        let mut rig = Rig::new("compressed");
        rig.add_case(case);
        let done = finished(rig.run(PostProcess::Unpack).0);
        assert_eq!(hashes(&done.results), expected(case), "{case}");
        assert_eq!(done.removed.len(), 3 + 4, "{case}");
    }
}

#[test]
fn an_archive_inside_an_archive_is_a_result_and_is_not_unpacked() {
    let mut rig = Rig::new("nested");
    rig.add_case("e2e/nested-archive");
    let done = finished(rig.run(PostProcess::Unpack).0);
    assert_eq!(names(&done.results), ["inner.rar", "top.txt"]);
    assert_eq!(hashes(&done.results), expected("e2e/nested-archive"));
}

#[test]
fn rar_sets_unpack_without_par2_data_by_their_own_checksums() {
    for (case, volumes) in [
        ("rar/rar5-stored-multivolume", 5),
        ("rar/rar4-stored-multivolume-old-naming", 4),
        ("rar/rar4-stored-multivolume-part-naming", 4),
        ("rar/rar4-lz-solid-multivolume", 4),
        ("rar/rar5-compressed-multivolume", 0),
    ] {
        let mut rig = Rig::new("plain-rar");
        rig.add_case(case);
        let done = finished(rig.run(PostProcess::Unpack).0);
        assert_eq!(hashes(&done.results), expected(case), "{case}");
        if volumes > 0 {
            assert_eq!(done.removed.len(), volumes, "{case}");
        }
    }
}

#[test]
fn volumes_with_names_that_follow_no_scheme_are_one_set_whatever_order_they_come_in() {
    let case = "rar/rar5-stored-multivolume";
    let mut rig = Rig::new("hex-volumes");
    for (hex, name) in [
        ("d1c0", "archive.part4.rar"),
        ("04ab", "archive.part1.rar"),
        ("9e77", "archive.part5.rar"),
        ("33f1", "archive.part2.rar"),
        ("b00b", "archive.part3.rar"),
    ] {
        rig.add_as(case, name, hex);
    }
    let done = finished(rig.run(PostProcess::Unpack).0);
    assert_eq!(hashes(&done.results), expected(case));
    assert!(rig.left_in_files(&done).is_empty());
}

/// What `rar/rar5-stored` and `rar/rar5-compressed`, or a set that holds what the first does,
/// unpack to side by side: both hold an `alpha.bin` of the same bytes.
fn stored_beside_compressed() -> std::collections::BTreeMap<String, String> {
    let stored = expected("rar/rar5-stored");
    let compressed = expected("rar/rar5-compressed");
    let mut want = stored.clone();
    want.insert("alpha.1.bin".to_owned(), compressed["alpha.bin"].clone());
    want.insert("text.txt".to_owned(), compressed["text.txt"].clone());
    want
}

#[test]
fn two_archives_whose_names_follow_no_scheme_are_two_sets_and_both_unpack() {
    let mut rig = Rig::new("two-loose");
    rig.add_as("rar/rar5-stored", "archive.rar", "0a1b2c3d4e5f");
    rig.add_as("rar/rar5-compressed", "archive.rar", "f5e4d3c2b1a0");
    let done = finished(rig.run(PostProcess::Unpack).0);
    assert_eq!(hashes(&done.results), stored_beside_compressed());
    assert!(rig.left_in_files(&done).is_empty());
}

#[test]
fn an_archive_whose_name_follows_no_scheme_is_a_set_of_its_own_beside_volumes_that_follow_none() {
    let case = "rar/rar5-stored-multivolume";
    let mut rig = Rig::new("loose-beside-loose-volumes");
    rig.add_as(case, "archive.part3.rar", "b00b");
    rig.add_as("rar/rar5-compressed", "archive.rar", "77aa");
    for (hex, name) in [
        ("d1c0", "archive.part4.rar"),
        ("04ab", "archive.part1.rar"),
        ("9e77", "archive.part5.rar"),
        ("33f1", "archive.part2.rar"),
    ] {
        rig.add_as(case, name, hex);
    }
    let done = finished(rig.run(PostProcess::Unpack).0);
    assert_eq!(hashes(&done.results), stored_beside_compressed());
    assert!(rig.left_in_files(&done).is_empty());
}

#[test]
fn two_sets_in_one_job_both_unpack() {
    let mut rig = Rig::new("two-sets-rar");
    rig.add_as("rar/rar5-stored", "archive.rar", "first.rar");
    for name in ["archive.rar", "archive.r00", "archive.r01", "archive.r02"] {
        rig.add_as(
            "rar/rar4-stored-multivolume-old-naming",
            name,
            &name.replace("archive", "second"),
        );
    }
    let done = finished(rig.run(PostProcess::Unpack).0);
    let want_first = expected("rar/rar5-stored");
    let want_second = expected("rar/rar4-stored-multivolume-old-naming");
    let got = hashes(&done.results);
    assert_eq!(got.len(), want_first.len() + want_second.len());
    for hash in want_first.values().chain(want_second.values()) {
        assert!(got.values().any(|got| got == hash), "{hash}");
    }
}

#[test]
fn paths_that_collide_get_numbers_and_nothing_is_overwritten() {
    let mut rig = Rig::new("collide");
    rig.add_as("rar/rar5-stored", "archive.rar", "one.rar");
    rig.add_as("rar/rar5-stored", "archive.rar", "two.rar");
    rig.add_bytes(
        "alpha.bin",
        b"a plain file that holds the name an entry wants",
    );
    let done = finished(rig.run(PostProcess::Unpack).0);
    assert_eq!(
        names(&done.results),
        [
            "alpha.1.bin",
            "alpha.2.bin",
            "alpha.bin",
            "beta.1.txt",
            "beta.txt"
        ]
    );
    let got = hashes(&done.results);
    let want = expected("rar/rar5-stored");
    assert_eq!(
        got["alpha.bin"],
        sha256_hex(b"a plain file that holds the name an entry wants")
    );
    assert_eq!(got["alpha.1.bin"], want["alpha.bin"]);
    assert_eq!(got["alpha.2.bin"], want["alpha.bin"]);
    assert_eq!(got["beta.txt"], want["beta.txt"]);
    assert_eq!(got["beta.1.txt"], want["beta.txt"]);
}

fn expect_failure(case: &str, check: impl FnOnce(&JobError)) {
    let mut rig = Rig::new("failure");
    rig.add_case_except(case, &[]);
    let before = rig.listing();
    let error = failure(rig.run(PostProcess::Unpack).0);
    check(&error);
    assert_untouched(&rig, &before);
}

#[test]
fn a_set_missing_a_volume_fails_naming_the_volume_and_keeps_every_file() {
    expect_failure(
        "rar/rar5-damaged-missing-middle-volume",
        |error| match error {
            JobError::ExtractFailed {
                archive,
                reason: ExtractFailure::MissingVolume { volume },
            } => {
                assert_eq!(archive, "archive.part1.rar");
                assert_eq!(*volume, 2);
            }
            other => panic!("{other:?}"),
        },
    );
}

#[test]
fn flipped_bytes_in_a_volume_fail_the_checksum_and_publish_nothing() {
    expect_failure("rar/rar5-damaged-flipped-data", |error| {
        assert!(
            matches!(
                error,
                JobError::ExtractFailed {
                    reason: ExtractFailure::ChecksumMismatch { .. },
                    ..
                }
            ),
            "{error:?}"
        );
    });
}

#[test]
fn a_truncated_volume_fails_as_truncated() {
    expect_failure("rar/rar5-damaged-truncated-volume", |error| {
        assert!(
            matches!(
                error,
                JobError::ExtractFailed {
                    reason: ExtractFailure::Truncated,
                    ..
                }
            ),
            "{error:?}"
        );
    });
}

#[test]
fn an_entry_that_would_leave_the_output_directory_fails_before_any_file_is_written() {
    expect_failure("rar/rar5-traversal-parent", |error| {
        assert!(
            matches!(
                error,
                JobError::ExtractFailed {
                    reason: ExtractFailure::UnsafeName { .. },
                    ..
                }
            ),
            "{error:?}"
        );
    });
}

#[test]
fn archives_the_unpacker_does_not_handle_are_unsupported_archives() {
    let cases = [
        ("rar/rar5-symlink", Unsupported::Symlink),
        ("rar/rar4-legacy-v15", Unsupported::LegacyMethod),
        ("rar/rar4-encrypted-data", Unsupported::Rar4Encryption),
    ];
    for (case, want) in cases {
        expect_failure(case, |error| match error {
            JobError::UnsupportedArchive { reason: got } => assert_eq!(*got, want, "{case}"),
            other => panic!("{case}: {other:?}"),
        });
    }
}

#[test]
fn a_dictionary_over_the_cap_is_unsupported() {
    let mut rig = Rig::new("dictionary");
    rig.add_case("rar/rar5-dict-256m");
    rig.dictionary_cap = 64 << 20;
    let error = failure(rig.run(PostProcess::Unpack).0);
    assert!(matches!(
        error,
        JobError::UnsupportedArchive {
            reason: Unsupported::DictionaryTooLarge
        }
    ));
}

#[test]
fn seven_zip_and_zip_archives_are_left_packed_with_a_warning_and_the_job_finishes() {
    for (name, bytes, format) in [
        (
            "a.7z",
            &b"7z\xbc\xaf\x27\x1c\0\x04 and the rest"[..],
            ArchiveFormat::SevenZip,
        ),
        ("subs.zip", b"PK\x03\x04 and the rest", ArchiveFormat::Zip),
    ] {
        let mut rig = Rig::new(name);
        rig.add_bytes(name, bytes);
        let (outcome, recorder) = rig.run(PostProcess::Unpack);
        let done = finished(outcome);
        assert_eq!(names(&done.results), [name]);
        assert!(done.removed.is_empty());
        assert_eq!(
            done.report.left_packed,
            [PackedArchive {
                name: name.into(),
                format
            }]
        );
        assert_eq!(done.report.extracted_files, 0);
        assert_eq!(fs::read(&done.results[0].path).unwrap(), bytes);
        let warned: Vec<JobWarning> = recorder
            .events()
            .into_iter()
            .filter_map(|event| match event {
                JobEvent::Warning(warning) => Some(warning),
                _ => None,
            })
            .collect();
        assert_eq!(
            warned,
            [JobWarning::ArchiveLeftPacked {
                name: name.into(),
                format
            }]
        );
    }
}

#[test]
fn the_other_modes_say_nothing_of_a_zip_because_they_do_not_unpack() {
    for mode in [
        PostProcess::DownloadOnly,
        PostProcess::Verify,
        PostProcess::Repair,
    ] {
        let mut rig = Rig::new("zip-no-unpack");
        rig.add_bytes("subs.zip", b"PK\x03\x04 and the rest");
        let (outcome, recorder) = rig.run(mode);
        let done = finished(outcome);
        assert!(done.report.left_packed.is_empty(), "{mode:?}");
        assert!(
            recorder
                .events()
                .iter()
                .all(|event| !matches!(event, JobEvent::Warning(_))),
            "{mode:?}"
        );
    }
}

#[test]
fn a_rar_set_is_unpacked_beside_a_zip_that_is_passed_through() {
    let mut rig = Rig::new("rar-and-zip");
    rig.add_case(STORED);
    rig.add_bytes("extras.zip", b"PK\x03\x04 and the rest");
    let (outcome, _) = rig.run(PostProcess::Unpack);
    let done = finished(outcome);
    assert_eq!(
        names(&done.results),
        ["extras.zip", "movie.bin", "readme.txt", "sub/extra.bin"]
    );
    assert_eq!(done.report.extracted_files, 3);
    assert_eq!(done.report.left_packed.len(), 1);
    assert_eq!(done.removed.len(), 9, "the volumes and the PAR2 files go");
}

#[test]
fn other_zip_containers_are_files() {
    let mut rig = Rig::new("epub");
    rig.add_bytes("book.epub", b"PK\x03\x04 and the rest");
    let done = finished(rig.run(PostProcess::Unpack).0);
    assert_eq!(names(&done.results), ["book.epub"]);
}

#[test]
fn a_stale_staging_directory_from_an_earlier_run_is_cleared_first() {
    let mut rig = Rig::new("stale");
    rig.add_case("rar/rar5-stored");
    let stale = extracted_dir(&rig);
    fs::create_dir_all(stale.join("old")).unwrap();
    fs::write(stale.join("old/leftover"), b"x").unwrap();
    let done = finished(rig.run(PostProcess::Unpack).0);
    assert_eq!(names(&done.results), ["alpha.bin", "beta.txt"]);
    assert!(!Path::new(&stale.join("old")).exists());
}

#[test]
fn unpacking_reports_a_failure_before_publishing_so_no_output_exists_to_clean() {
    let mut rig = Rig::new("no-output");
    rig.add_case("rar/rar5-damaged-flipped-data");
    let before = rig.listing();
    let (outcome, recorder) = rig.run(PostProcess::Unpack);
    assert!(outcome.is_err());
    assert_eq!(recorder.stages(), [Stage::Verify, Stage::Extract]);
    assert!(
        !recorder
            .events()
            .iter()
            .any(|event| matches!(event, JobEvent::FileRenamed { .. }))
    );
    assert_eq!(rig.listing(), before);
}

#[test]
fn results_move_into_the_output_directory_with_their_directories_and_the_work_dir_goes() {
    let mut rig = Rig::new("publish");
    rig.add_case(STORED);
    let done = finished(rig.run(PostProcess::Unpack).0);
    let target = rig.scratch_path("out/release");
    let go_on = || false;
    let placed = publish_results(&rig.work, &target, &done.results, true, &go_on, &go_on).unwrap();
    assert_eq!(placed.len(), 3);
    assert_eq!(
        fs::read(target.join("sub/extra.bin")).unwrap().len(),
        20_000
    );
    let mut got = std::collections::BTreeMap::new();
    for (relative, path) in [
        ("movie.bin", target.join("movie.bin")),
        ("readme.txt", target.join("readme.txt")),
        ("sub/extra.bin", target.join("sub/extra.bin")),
    ] {
        got.insert(relative.to_owned(), sha256_hex(&fs::read(path).unwrap()));
    }
    assert_eq!(got, expected(STORED));
    assert!(!rig.work.root.exists());
}

fn assert_send<T: Send>() {}

#[test]
fn a_processor_can_run_on_one_thread_and_resume_on_another() {
    assert_send::<crate::postprocess::PostProcessor>();
    assert_send::<Result<crate::postprocess::PostOutcome, JobError>>();
    let mut rig = Rig::new("threads");
    for name in [
        "post.par2",
        "post.vol00+1.par2",
        "alpha.bin",
        "beta.bin",
        "gamma.txt",
    ] {
        rig.add("e2e/dod2-repair", name);
    }
    rig.skip("e2e/dod2-repair", "post.vol01+2.par2", 2);
    rig.skip("e2e/dod2-repair", "post.vol03+4.par2", 4);
    rig.skip("e2e/dod2-repair", "post.vol07+8.par2", 8);
    rig.drop_bytes("alpha.bin", 20_000..30_000);
    rig.drop_bytes("beta.bin", 10_000..20_000);
    let processor = rig.processor(PostProcess::Unpack);
    let (mut processor, volumes) = std::thread::spawn(move || {
        let mut processor = processor;
        let outcome = processor.run(&|_| true).unwrap();
        let crate::postprocess::PostOutcome::NeedRecoveryVolumes { volumes, .. } = outcome else {
            panic!("{outcome:?}");
        };
        (processor, volumes)
    })
    .join()
    .unwrap();
    processor.volumes_arrived(rig.deliver(&volumes), 100);
    let outcome = std::thread::spawn(move || processor.run(&|_| true))
        .join()
        .unwrap();
    assert_eq!(
        hashes(&finished(outcome).results),
        expected("e2e/dod2-repair")
    );
}

#[test]
fn a_failure_in_a_later_set_removes_what_the_earlier_set_unpacked_and_deletes_no_volume() {
    let mut rig = Rig::new("second-set-fails");
    rig.add_as("rar/rar5-stored", "archive.rar", "a-first.rar");
    for name in [
        "archive.part1.rar",
        "archive.part2.rar",
        "archive.part3.rar",
        "archive.part4.rar",
        "archive.part5.rar",
    ] {
        rig.add_as("rar/rar5-damaged-flipped-data", name, &format!("b-{name}"));
    }
    let before = rig.listing();
    let error = failure(rig.run(PostProcess::Unpack).0);
    assert!(
        matches!(
            error,
            JobError::ExtractFailed {
                reason: ExtractFailure::ChecksumMismatch { .. },
                ..
            }
        ),
        "{error:?}"
    );
    assert_untouched(&rig, &before);
}

fn discards(recorder: &super::support::Recorder) -> Vec<crate::events::DirectUnpackDiscard> {
    recorder
        .events()
        .into_iter()
        .filter_map(|event| match event {
            JobEvent::DirectUnpackDiscarded { reason, .. } => Some(reason),
            _ => None,
        })
        .collect()
}

fn discarded_archives(recorder: &super::support::Recorder) -> Vec<String> {
    recorder
        .events()
        .into_iter()
        .filter_map(|event| match event {
            JobEvent::DirectUnpackDiscarded { archive, .. } => Some(archive),
            _ => None,
        })
        .collect()
}

#[test]
fn an_unpack_that_ended_before_verification_is_used_when_nothing_contradicts_it() {
    let mut rig = Rig::new("early-used");
    rig.add_case(STORED);
    let direct = vec![rig.unpack_early(0, &STORED_VOLUMES)];
    let (outcome, recorder) = rig.run_after(PostProcess::Unpack, direct);
    let done = finished(outcome);
    assert!(done.report.direct_unpack);
    assert_eq!(hashes(&done.results), expected(STORED));
    assert!(discards(&recorder).is_empty());
    assert_eq!(recorder.stages(), [Stage::Verify, Stage::Extract]);
    assert_eq!(done.removed.len(), 9);
}

#[test]
fn an_unpack_that_ended_before_verification_is_not_used_when_par2_finds_a_volume_changed() {
    // The last volume has bytes after the archive's end: the archive unpacks whole and every
    // checksum passes, and PAR2 says the volume is not the one it protects. Verification comes
    // after the unpack here, whatever the order a real job's threads happen to run in.
    let mut rig = Rig::new("early-changed");
    rig.add_case(STORED);
    let path = rig.path("archive.part4.rar");
    let mut volume = fs::read(&path).unwrap();
    volume.extend_from_slice(&[0x5a; 123]);
    fs::write(&path, volume).unwrap();
    let direct = vec![rig.unpack_early(0, &STORED_VOLUMES)];
    let (outcome, recorder) = rig.run_after(PostProcess::Unpack, direct);
    let done = finished(outcome);
    assert!(!done.report.direct_unpack);
    assert_eq!(hashes(&done.results), expected(STORED));
    assert_eq!(
        discards(&recorder),
        [crate::events::DirectUnpackDiscard::DamagedVolume]
    );
    assert_eq!(
        recorder.stages(),
        [Stage::Verify, Stage::Repair, Stage::Extract]
    );
}

#[test]
fn an_unpack_that_ended_before_verification_is_not_used_when_a_downloaded_file_has_a_name_it_made()
{
    let mut rig = Rig::new("early-name");
    rig.add_case(STORED);
    rig.add_bytes("readme.txt", b"a downloaded file");
    let direct = vec![rig.unpack_early(0, &STORED_VOLUMES)];
    let (outcome, recorder) = rig.run_after(PostProcess::Unpack, direct);
    let done = finished(outcome);
    assert!(!done.report.direct_unpack);
    assert_eq!(
        discards(&recorder),
        [crate::events::DirectUnpackDiscard::DifferentSet]
    );
    assert_eq!(
        names(&done.results),
        ["movie.bin", "readme.1.txt", "readme.txt", "sub/extra.bin"]
    );
}

#[test]
fn a_set_that_was_unpacked_early_is_used_beside_a_later_set_that_was_not() {
    let mut rig = Rig::new("early-one-of-two");
    rig.add_case(STORED);
    rig.add_as("rar/rar5-stored", "archive.rar", "b.rar");
    let direct = vec![rig.unpack_early(0, &STORED_VOLUMES)];
    let (outcome, recorder) = rig.run_after(PostProcess::Unpack, direct);
    let done = finished(outcome);
    assert!(
        done.report.direct_unpack,
        "the set that was unpacked is used"
    );
    assert!(discards(&recorder).is_empty());
    assert_eq!(done.report.extracted_files, 3 + 2);
    let mut want = expected(STORED);
    want.extend(expected("rar/rar5-stored"));
    assert_eq!(hashes(&done.results), want);
}

/// A set whose unpacker is held at its first write when post-processing begins, and a set that
/// was not begun. The first fraction that is not zero lets the unpacker go on.
#[test]
fn an_unpack_that_outlives_the_download_goes_on_telling_how_far_it_is() {
    let mut rig = Rig::new("early-still-busy");
    rig.add_case(STORED);
    rig.add_as("rar/rar5-stored", "archive.rar", "b.rar");
    let permits = DirectPermits::new();
    let turn = permits.hold();
    let direct = rig.begin_early(0, &STORED_VOLUMES, permits);
    let pause = direct.pausing();
    pause(true);
    drop(turn);

    let recorder = Recorder::default();
    let deadline = Instant::now() + Duration::from_secs(30);
    let observe = |update: Update| {
        let moved = matches!(update, Update::Fraction(fraction) if fraction > 0.0);
        recorder.observer()(update);
        if moved && recorder.stages().last() == Some(&Stage::Extract) {
            pause(false);
        }
        Instant::now() < deadline
    };
    let mut input = rig.input(PostProcess::Unpack);
    input.direct = vec![direct];
    let done = finished(PostProcessor::new(input).run(&observe));

    assert!(done.report.direct_unpack);
    let (_, heard) = recorder.fractions().pop().unwrap();
    assert!(heard.is_sorted(), "{heard:?}");
    assert!(
        heard.iter().any(|&part| 0.0 < part && part < 0.5),
        "{heard:?}"
    );
    assert_eq!(heard.last(), Some(&1.0));
}

/// The first set is still being unpacked when the download ends, and the second was unpacked whole
/// but is found damaged, so that it is unpacked again. What was read of it is no progress.
#[test]
fn a_set_that_has_to_be_unpacked_again_takes_no_progress_back() {
    let mut rig = Rig::new("early-progress-back");
    rig.add_case(STORED);
    let subs = add_subs(&mut rig, "a-subs");
    let subs: Vec<&str> = subs.iter().map(String::as_str).collect();
    change_the_last_stored_volume(&rig);
    let refused = rig.unpack_early(0, &STORED_VOLUMES);
    let permits = DirectPermits::new();
    let turn = permits.hold();
    let busy = rig.begin_early(1, &subs, permits);
    let pause = busy.pausing();
    pause(true);
    drop(turn);

    let recorder = Recorder::default();
    let deadline = Instant::now() + Duration::from_secs(30);
    let observe = |update: Update| {
        let told = matches!(update, Update::Fraction(_));
        recorder.observer()(update);
        if told && recorder.stages().last() == Some(&Stage::Extract) {
            pause(false);
        }
        Instant::now() < deadline
    };
    let mut input = rig.input(PostProcess::Unpack);
    input.direct = vec![refused, busy];
    finished(PostProcessor::new(input).run(&observe));
    let (_, heard) = recorder.fractions().pop().unwrap();
    assert!(heard.is_sorted(), "{heard:?}");
}

/// The one set is waited for, and only its end shows that a file it made has a downloaded file's
/// name, so it is unpacked again: that is the rest of the progress, and the end of it is the end.
#[test]
fn a_set_that_is_refused_after_the_wait_for_it_takes_no_progress_back() {
    let mut rig = Rig::new("early-refused-late");
    rig.add_case(STORED);
    rig.add_bytes("readme.txt", b"a downloaded file");
    let permits = DirectPermits::new();
    let turn = permits.hold();
    let busy = rig.begin_early(0, &STORED_VOLUMES, permits);
    let pause = busy.pausing();
    pause(true);
    drop(turn);

    let recorder = Recorder::default();
    let deadline = Instant::now() + Duration::from_secs(30);
    let observe = |update: Update| {
        let moved = matches!(update, Update::Fraction(fraction) if fraction > 0.0);
        recorder.observer()(update);
        if moved && recorder.stages().last() == Some(&Stage::Extract) {
            pause(false);
        }
        Instant::now() < deadline
    };
    let mut input = rig.input(PostProcess::Unpack);
    input.direct = vec![busy];
    let done = finished(PostProcessor::new(input).run(&observe));

    assert!(!done.report.direct_unpack);
    let (_, heard) = recorder.fractions().pop().unwrap();
    assert!(heard.is_sorted(), "{heard:?}");
    let whole = heard.iter().filter(|&&part| part == 1.0).count();
    assert_eq!((whole, heard.last()), (1, Some(&1.0)), "{heard:?}");
}

/// The volumes of `rar/rar5-stored-multivolume`, under names that start with `stem`.
fn add_subs(rig: &mut Rig, stem: &str) -> Vec<String> {
    (1..=5)
        .map(|number| {
            let name = format!("{stem}.part{number}.rar");
            rig.add_as(
                "rar/rar5-stored-multivolume",
                &format!("archive.part{number}.rar"),
                &name,
            );
            name
        })
        .collect()
}

fn two_sets_expected() -> std::collections::BTreeMap<String, String> {
    let mut want = expected(STORED);
    want.extend(expected("rar/rar5-stored-multivolume"));
    want
}

#[test]
fn two_sets_that_were_unpacked_early_are_both_used_whichever_the_post_lists_first() {
    let mut rig = Rig::new("early-two-sets");
    rig.add_case(STORED);
    let subs = add_subs(&mut rig, "subs");
    let subs: Vec<&str> = subs.iter().map(String::as_str).collect();
    let direct = vec![
        rig.unpack_early(1, &subs),
        rig.unpack_early(0, &STORED_VOLUMES),
    ];
    let (outcome, recorder) = rig.run_after(PostProcess::Unpack, direct);
    let done = finished(outcome);
    assert!(done.report.direct_unpack);
    assert!(discards(&recorder).is_empty());
    assert_eq!(recorder.stages(), [Stage::Verify, Stage::Extract]);
    assert_eq!(hashes(&done.results), two_sets_expected());
    assert_eq!(done.report.extracted_files, 3 + 2);
}

/// Gives the last volume of `STORED` bytes after the archive's end: its archive unpacks whole,
/// and PAR2 says the volume is not the one it protects.
fn change_the_last_stored_volume(rig: &Rig) {
    let path = rig.path("archive.part4.rar");
    let mut volume = fs::read(&path).unwrap();
    volume.extend_from_slice(&[0x5a; 123]);
    fs::write(&path, volume).unwrap();
}

#[test]
fn a_damaged_set_is_unpacked_again_and_a_clean_set_before_it_keeps_what_was_unpacked_early() {
    // The clean set has no PAR2 data and nothing against it, and comes first.
    let mut rig = Rig::new("early-one-damaged");
    rig.add_case(STORED);
    let subs = add_subs(&mut rig, "a-subs");
    let subs: Vec<&str> = subs.iter().map(String::as_str).collect();
    change_the_last_stored_volume(&rig);
    let direct = vec![
        rig.unpack_early(0, &STORED_VOLUMES),
        rig.unpack_early(1, &subs),
    ];
    let (outcome, recorder) = rig.run_after(PostProcess::Unpack, direct);
    let done = finished(outcome);
    assert!(done.report.direct_unpack, "the clean set was used");
    assert_eq!(
        discards(&recorder),
        [crate::events::DirectUnpackDiscard::DamagedVolume]
    );
    assert_eq!(discarded_archives(&recorder), ["archive.part1.rar"]);
    assert_eq!(hashes(&done.results), two_sets_expected());
    let used: Vec<_> = done
        .results
        .iter()
        .filter(|result| result.path.starts_with(rig.work.root.join("early-1")))
        .collect();
    assert_eq!(
        used.len(),
        2,
        "the clean set's files are the ones unpacked early"
    );
    assert!(
        !rig.work.root.join("early-0").exists(),
        "the damaged set's early files are gone"
    );
}

#[test]
fn a_damaged_set_sends_every_set_after_it_to_the_unpacking_after_the_download() {
    let mut rig = Rig::new("early-damaged-first");
    rig.add_case(STORED);
    let subs = add_subs(&mut rig, "subs");
    let subs: Vec<&str> = subs.iter().map(String::as_str).collect();
    change_the_last_stored_volume(&rig);
    let direct = vec![
        rig.unpack_early(1, &subs),
        rig.unpack_early(0, &STORED_VOLUMES),
    ];
    let (outcome, recorder) = rig.run_after(PostProcess::Unpack, direct);
    let done = finished(outcome);
    assert!(!done.report.direct_unpack);
    assert_eq!(
        discards(&recorder),
        [
            crate::events::DirectUnpackDiscard::DamagedVolume,
            crate::events::DirectUnpackDiscard::EarlierSet
        ]
    );
    assert_eq!(
        discarded_archives(&recorder),
        ["archive.part1.rar", "subs.part1.rar"]
    );
    assert_eq!(hashes(&done.results), two_sets_expected());
    assert!(!rig.work.root.join("early-0").exists());
    assert!(!rig.work.root.join("early-1").exists());
}

#[test]
fn two_sets_that_make_a_file_of_one_name_are_settled_in_the_post_s_order_not_the_finishing_order() {
    let mut rig = Rig::new("early-same-name");
    for set in ["x", "y"] {
        for number in 1..=5 {
            rig.add_as(
                "rar/rar5-stored-multivolume",
                &format!("archive.part{number}.rar"),
                &format!("{set}.part{number}.rar"),
            );
        }
    }
    let x: Vec<String> = (1..=5).map(|n| format!("x.part{n}.rar")).collect();
    let y: Vec<String> = (1..=5).map(|n| format!("y.part{n}.rar")).collect();
    let (x, y): (Vec<&str>, Vec<&str>) = (
        x.iter().map(String::as_str).collect(),
        y.iter().map(String::as_str).collect(),
    );
    // The later set is the one that finishes first.
    let direct = vec![rig.unpack_early(1, &y), rig.unpack_early(0, &x)];
    let (outcome, recorder) = rig.run_after(PostProcess::Unpack, direct);
    let done = finished(outcome);
    assert!(done.report.direct_unpack, "the first set is used");
    assert_eq!(
        discards(&recorder),
        [crate::events::DirectUnpackDiscard::DifferentSet]
    );
    assert_eq!(discarded_archives(&recorder), ["y.part1.rar"]);
    assert_eq!(
        names(&done.results),
        ["alpha.1.bin", "alpha.bin", "beta.1.txt", "beta.txt"],
        "the second set's files are numbered, as unpacking both after the download numbers them"
    );
    let mut again = Rig::new("early-same-name-plain");
    for set in ["x", "y"] {
        for number in 1..=5 {
            again.add_as(
                "rar/rar5-stored-multivolume",
                &format!("archive.part{number}.rar"),
                &format!("{set}.part{number}.rar"),
            );
        }
    }
    let plain = finished(again.run(PostProcess::Unpack).0);
    assert_eq!(hashes(&done.results), hashes(&plain.results));
}

#[test]
fn a_failure_in_a_set_that_is_unpacked_after_the_download_removes_the_sets_that_were_unpacked_early()
 {
    let mut rig = Rig::new("early-then-fail");
    rig.add_case(STORED);
    for name in [
        "archive.part1.rar",
        "archive.part2.rar",
        "archive.part3.rar",
        "archive.part4.rar",
        "archive.part5.rar",
    ] {
        rig.add_as("rar/rar5-damaged-flipped-data", name, &format!("b-{name}"));
    }
    let direct = vec![rig.unpack_early(0, &STORED_VOLUMES)];
    let before = rig.listing();
    let (outcome, _) = rig.run_after(PostProcess::Unpack, direct);
    assert!(matches!(
        failure(outcome),
        JobError::ExtractFailed {
            reason: ExtractFailure::ChecksumMismatch { .. },
            ..
        }
    ));
    assert_eq!(rig.listing(), before, "no file of the download is touched");
    assert!(!rig.work.root.join("early-0").exists());
    assert!(!extracted_dir(&rig).exists());
}

/// A RAR 5 number, seven bits to a byte, low first.
pub(super) fn vint(mut value: u64) -> Vec<u8> {
    let mut out = Vec::new();
    loop {
        let byte = (value & 0x7f) as u8;
        value >>= 7;
        if value == 0 {
            out.push(byte);
            return out;
        }
        out.push(byte | 0x80);
    }
}

/// A RAR 5 header: its CRC32 and size around the type, the flags, the size of the data that
/// follows it if any, and the fields.
pub(super) fn rar5_block(kind: u64, fields: &[u8], data: Option<&[u8]>) -> Vec<u8> {
    let mut body = vint(kind);
    body.extend(vint(if data.is_some() { 0x02 } else { 0 }));
    if let Some(data) = data {
        body.extend(vint(data.len() as u64));
    }
    body.extend_from_slice(fields);
    let mut sized = vint(body.len() as u64);
    sized.extend(body);
    let mut out = crc32fast::hash(&sized).to_le_bytes().to_vec();
    out.extend(sized);
    out.extend_from_slice(data.unwrap_or_default());
    out
}

/// The RAR 5 header of a stored file and its data, with its CRC32.
pub(super) fn stored_entry(name: &str, data: &[u8]) -> Vec<u8> {
    entry(name, data.len() as u64, 0, data)
}

/// The RAR 5 header of a file that `compression` packs into `data`, which unpacks to `size`
/// bytes, with the CRC32 of `data`.
fn entry(name: &str, size: u64, compression: u64, data: &[u8]) -> Vec<u8> {
    let mut fields = vint(0x04);
    fields.extend(vint(size));
    fields.extend(vint(0o644));
    fields.extend(crc32fast::hash(data).to_le_bytes());
    fields.extend(vint(compression));
    fields.extend(vint(1));
    fields.extend(vint(name.len() as u64));
    fields.extend_from_slice(name.as_bytes());
    rar5_block(2, &fields, Some(data))
}

/// A one-volume RAR 5 archive that stores `files`, each with its CRC32.
pub(super) fn stored_rar5(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = b"Rar!\x1a\x07\x01\x00".to_vec();
    out.extend(rar5_block(1, &vint(0), None));
    for (name, data) in files {
        out.extend(stored_entry(name, data));
    }
    out.extend(rar5_block(5, &vint(0), None));
    out
}

/// The post's sets, built into a fresh rig: its two sets are `STORED`'s and `b.rar`.
fn stored_and(name: &str, second: &[(&str, &[u8])]) -> Rig {
    let mut rig = Rig::new(name);
    rig.add_case(STORED);
    rig.add_bytes("b.rar", &stored_rar5(second));
    rig
}

#[test]
fn a_set_after_one_that_is_unpacked_after_the_download_is_unpacked_after_it_too() {
    // The first set makes the directory `sub`, the second a file of that name. Unpacking both
    // after the download gives the first set the directory and numbers the file. Taking the
    // second set's early files would give the file the name first and leave no path for
    // `sub/extra.bin`.
    let second: [(&str, &[u8]); 1] = [("sub", b"a file named as the first set's directory")];
    let rig = stored_and("early-after-a-late-set", &second);
    let direct = vec![rig.unpack_early(1, &["b.rar"])];
    let (outcome, recorder) = rig.run_after(PostProcess::Unpack, direct);
    let done = finished(outcome);
    assert!(!done.report.direct_unpack);
    assert_eq!(
        discards(&recorder),
        [crate::events::DirectUnpackDiscard::EarlierSet]
    );
    assert_eq!(
        names(&done.results),
        ["movie.bin", "readme.txt", "sub.1", "sub/extra.bin"]
    );
    let again = stored_and("early-after-a-late-set-plain", &second);
    let plain = finished(again.run(PostProcess::Unpack).0);
    assert_eq!(hashes(&done.results), hashes(&plain.results));
}

#[test]
fn a_name_two_sets_share_is_numbered_as_after_the_download_when_only_the_second_was_unpacked_early()
{
    let second: [(&str, &[u8]); 1] = [("readme.txt", b"the second set's readme")];
    let rig = stored_and("early-numbering", &second);
    let direct = vec![rig.unpack_early(1, &["b.rar"])];
    let (outcome, recorder) = rig.run_after(PostProcess::Unpack, direct);
    let done = finished(outcome);
    assert_eq!(
        discards(&recorder),
        [crate::events::DirectUnpackDiscard::EarlierSet]
    );
    let again = stored_and("early-numbering-plain", &second);
    let plain = finished(again.run(PostProcess::Unpack).0);
    assert_eq!(
        hashes(&plain.results)["readme.1.txt"],
        sha256_hex(b"the second set's readme"),
        "unpacking after the download numbers the second set's file"
    );
    assert_eq!(hashes(&done.results), hashes(&plain.results));
}

/// `rar/rar5-encrypted-data`, whose password is `secret`, as `a.rar`, and the volumes of
/// `e2e/dod5-password-data`, whose password is [`PASSWORD`], as `b.part1.rar` and `b.part2.rar`.
fn two_passwords(name: &str, passwords: &[&str]) -> Rig {
    let mut rig = Rig::new(name);
    rig.add_as("rar/rar5-encrypted-data", "archive.rar", "a.rar");
    for number in 1..=2 {
        rig.add_as(
            "e2e/dod5-password-data",
            &format!("archive.part{number}.rar"),
            &format!("b.part{number}.rar"),
        );
    }
    rig.passwords = passwords.iter().map(|word| (*word).to_owned()).collect();
    rig
}

#[test]
fn sets_that_need_different_passwords_fail_as_after_the_download_when_the_first_was_unpacked_early()
{
    let passwords = ["secret", PASSWORD];
    let plain = failure(
        two_passwords("passwords-plain", &passwords)
            .run(PostProcess::Unpack)
            .0,
    );
    assert!(matches!(plain, JobError::WrongPassword), "{plain:?}");
    let rig = two_passwords("passwords-early", &passwords);
    let direct = vec![rig.unpack_early(0, &["a.rar"])];
    let before = rig.listing();
    let (outcome, recorder) = rig.run_after(PostProcess::Unpack, direct);
    let error = failure(outcome);
    assert!(matches!(error, JobError::WrongPassword), "{error:?}");
    assert_eq!(
        discards(&recorder),
        [crate::events::DirectUnpackDiscard::Password]
    );
    assert_eq!(rig.listing(), before);
    assert!(!rig.work.root.join("early-0").exists());
    assert!(!extracted_dir(&rig).exists());
}

#[test]
fn a_set_unpacked_early_with_the_first_password_is_unpacked_again_when_another_needs_a_later_one() {
    // The first set is not encrypted, so every password unpacks it; the second needs the second
    // password, which unpacking after the download tries for every set.
    let build = |name| {
        let mut rig = Rig::new(name);
        rig.add_case(STORED);
        rig.add_as("rar/rar5-encrypted-data", "archive.rar", "b.rar");
        rig.passwords = vec!["not-it".to_owned(), "secret".to_owned()];
        rig
    };
    let rig = build("passwords-second");
    let direct = vec![rig.unpack_early(0, &STORED_VOLUMES)];
    let (outcome, recorder) = rig.run_after(PostProcess::Unpack, direct);
    let done = finished(outcome);
    assert!(!done.report.direct_unpack);
    assert_eq!(
        discards(&recorder),
        [crate::events::DirectUnpackDiscard::Password]
    );
    assert_eq!(discarded_archives(&recorder), ["archive.part1.rar"]);
    assert!(!rig.work.root.join("early-0").exists());
    let again = build("passwords-second-plain");
    let plain = finished(again.run(PostProcess::Unpack).0);
    assert_eq!(hashes(&done.results), hashes(&plain.results));
    let mut want = expected(STORED);
    want.extend(expected("rar/rar5-encrypted-data"));
    assert_eq!(hashes(&done.results), want);
}
