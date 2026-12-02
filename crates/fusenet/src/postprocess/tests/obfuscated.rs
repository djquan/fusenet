//! Files whose posted names say nothing: they are told apart by their content.

use std::fs;

use super::classes::{DOD2, PAR2, PAYLOAD};
use super::support::{Rig, expected, finished, fixture_dir, hashes, names, sha256_hex};
use crate::events::JobEvent;
use crate::options::PostProcess;
use crate::postprocess::Stage;

pub(super) const OBFUSCATED: &str = "e2e/dod3-obfuscated";
const OBFUSCATED_RAR: &str = "e2e/dod3-obfuscated-rar";

/// The original name of each hex name, from the fixture's `mapping.txt`.
fn mapping(case: &str) -> Vec<(String, String)> {
    fs::read_to_string(fixture_dir(case).join("mapping.txt"))
        .unwrap()
        .lines()
        .map(|line| {
            let (hex, name) = line.split_once(' ').unwrap();
            (hex.to_owned(), name.to_owned())
        })
        .collect()
}

pub(super) fn hex_of(case: &str, name: &str) -> String {
    mapping(case)
        .into_iter()
        .find(|(_, original)| original == name)
        .unwrap()
        .0
}

#[test]
fn obfuscated_files_get_their_par2_names_and_the_par2_files_need_no_extension_to_be_known() {
    let mut rig = Rig::new("obfuscated");
    rig.add_case(OBFUSCATED);
    let (outcome, recorder) = rig.run(PostProcess::Unpack);
    let done = finished(outcome);
    assert_eq!(hashes(&done.results), expected(OBFUSCATED));
    assert_eq!(names(&done.results), PAYLOAD);
    assert_eq!(done.removed.len(), PAR2.len());
    let mut on_disk: Vec<String> = PAYLOAD
        .iter()
        .map(|name| hex_of(OBFUSCATED, name))
        .collect();
    on_disk.sort();
    assert_eq!(
        rig.left_in_files(&done),
        on_disk,
        "the files keep their own names on disk, and only the results are named by PAR2"
    );
    assert_eq!(recorder.stages(), [Stage::Verify]);

    let mut renamed: Vec<(String, String)> = recorder
        .events()
        .into_iter()
        .map(|event| match event {
            JobEvent::FileRenamed { from, to, .. } => (from, to),
            other => panic!("{other:?}"),
        })
        .collect();
    renamed.sort();
    let mut want: Vec<(String, String)> = PAYLOAD
        .iter()
        .map(|name| (hex_of(OBFUSCATED, name), (*name).to_owned()))
        .collect();
    want.sort();
    assert_eq!(renamed, want);
}

#[test]
fn obfuscated_archive_volumes_are_named_back_so_they_can_be_grouped_and_unpacked() {
    let mut rig = Rig::new("obfuscated-rar");
    rig.add_case(OBFUSCATED_RAR);
    let (outcome, recorder) = rig.run(PostProcess::Unpack);
    let done = finished(outcome);
    assert_eq!(hashes(&done.results), expected(OBFUSCATED_RAR));
    assert_eq!(done.removed.len(), 9, "four volumes and five PAR2 files");
    assert_eq!(recorder.stages(), [Stage::Verify, Stage::Extract]);
    let renamed: Vec<String> = recorder
        .events()
        .into_iter()
        .filter_map(|event| match event {
            JobEvent::FileRenamed { to, .. } => Some(to),
            _ => None,
        })
        .collect();
    assert_eq!(renamed.len(), 4);
    assert!(renamed.iter().all(|name| name.starts_with("archive.part")));
    assert!(
        rig.left_in_files(&done).is_empty(),
        "every volume was an intermediate"
    );
}

#[test]
fn a_damaged_obfuscated_file_the_download_knows_is_damaged_is_found_by_its_length() {
    let mut rig = Rig::new("obfuscated-damaged-head");
    rig.add_case(OBFUSCATED);
    let alpha = hex_of(OBFUSCATED, "alpha.bin");
    rig.drop_bytes(&alpha, 0..10_000);
    let (outcome, recorder) = rig.run(PostProcess::Unpack);
    let done = finished(outcome);
    assert_eq!(hashes(&done.results), expected(OBFUSCATED));
    assert_eq!(recorder.stages(), [Stage::Verify, Stage::Repair]);
    assert!(
        recorder.events().contains(&JobEvent::FileRenamed {
            file: rig
                .files
                .iter()
                .find(|f| f.path.ends_with(&alpha))
                .unwrap()
                .file,
            from: alpha,
            to: "alpha.bin".into(),
        })
    );
}

#[test]
fn files_that_hold_each_others_names_swap_without_clobbering() {
    let mut rig = Rig::new("swap");
    rig.add_case_except(DOD2, &["alpha.bin", "beta.bin"]);
    let dir = fixture_dir(DOD2);
    rig.add_bytes("alpha.bin", &fs::read(dir.join("beta.bin")).unwrap());
    rig.add_bytes("beta.bin", &fs::read(dir.join("alpha.bin")).unwrap());
    let (outcome, recorder) = rig.run(PostProcess::Unpack);
    let done = finished(outcome);
    assert_eq!(hashes(&done.results), expected(DOD2));
    let renames = recorder
        .events()
        .iter()
        .filter(|event| matches!(event, JobEvent::FileRenamed { .. }))
        .count();
    assert_eq!(renames, 2);
}

#[test]
fn a_file_that_takes_the_name_a_result_needs_is_never_overwritten() {
    let mut rig = Rig::new("name-taken");
    rig.add_case(OBFUSCATED);
    rig.add_bytes(
        "alpha.bin",
        b"an unrelated file that happens to have the name",
    );
    let done = finished(rig.run(PostProcess::Unpack).0);
    let hashes = hashes(&done.results);
    let want = expected(OBFUSCATED);
    assert_eq!(hashes["alpha.1.bin"], want["alpha.bin"]);
    assert_eq!(
        hashes["alpha.bin"],
        sha256_hex(b"an unrelated file that happens to have the name")
    );
    assert_eq!(hashes["beta.bin"], want["beta.bin"]);
}

#[test]
fn identical_files_are_both_matched_and_both_kept() {
    let mut rig = Rig::new("twins");
    rig.add_case("par2/obfuscated-identical-files");
    let mapping = mapping("par2/obfuscated-identical-files");
    assert_eq!(mapping.len(), 6);
    let done = finished(rig.run(PostProcess::Unpack).0);
    assert_eq!(
        names(&done.results),
        ["copy-a.bin", "copy-b.bin", "other.bin"]
    );
    let hashes = hashes(&done.results);
    assert_eq!(hashes["copy-a.bin"], hashes["copy-b.bin"]);
    assert_ne!(hashes["copy-a.bin"], hashes["other.bin"]);
}
