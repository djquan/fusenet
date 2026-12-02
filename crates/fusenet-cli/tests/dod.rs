//! The nine definition-of-done items of PLAN section 2, each through the real `fusenet`
//! binary against the real test server, with outputs compared by hash.
//!
//! The fixture sets are in `fixtures/e2e/`. Their articles are 10000 bytes, which is the part
//! size the damage tables in `fixtures/README.md` assume.
//!
//! | Item | Test |
//! |---|---|
//! | 1 | `dod1_a_clean_post_of_plain_files_downloads_byte_identical` |
//! | 2 | `dod2_missing_articles_are_repaired_and_only_the_volumes_that_are_needed_are_fetched`, `dod2_corrupt_articles_are_repaired_like_missing_ones` |
//! | 3 | `dod3_obfuscated_names_come_back_from_the_par2_metadata` |
//! | 4 | `dod4_a_multi_volume_stored_rar_is_extracted_and_its_volumes_and_par2_files_are_removed` |
//! | 5 | `dod5_a_password_protected_rar5_set_is_extracted_with_the_password_from_any_of_the_three_places`, `dod5_a_wrong_or_missing_password_exits_5_and_loses_nothing` |
//! | 6 | `dod6_an_unrepairable_post_fails_fast_and_says_how_many_blocks_it_needed` |
//! | 7 | `dod7_*` here, and `resume.rs` |
//! | 8 | `dod8_*` here, and `failover.rs` |
//! | 9 | `dod9_compressed_rar5_and_solid_rar4_sets_are_extracted_without_external_tools` |

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use fusenet_testserver::Faults;
use support::json::Json;
use support::*;

const PART: usize = 10_000;

/// The states the job went through, as `from>to`.
fn transitions(events: &[Json]) -> Vec<String> {
    events
        .iter()
        .filter(|event| event.event() == "state")
        .map(|event| format!("{}>{}", event.get("from").str(), event.get("to").str()))
        .collect()
}

fn names(array: &Json) -> Vec<String> {
    let mut names: Vec<String> = array
        .arr()
        .iter()
        .map(|entry| entry.get("name").str().to_owned())
        .collect();
    names.sort();
    names
}

#[tokio::test(flavor = "multi_thread")]
async fn dod1_a_clean_post_of_plain_files_downloads_byte_identical() {
    let case = "dod2-repair";
    let source = fixture_source(case, PART);
    let rig = Rig::plain(source.clone()).await;
    let run = rig.download(&["--json"]).await;
    assert_eq!(run.code(), 0, "{}", run.stderr());
    assert_eq!(tree_hashes(&rig.out_dir()), expected_outputs(case));
    let events = run.events();
    assert_eq!(
        transitions(&events),
        [
            "queued>downloading",
            "downloading>verifying",
            "verifying>completed"
        ]
    );
    let done = events.last().unwrap();
    assert_eq!(done.event(), "completed");
    assert_eq!(done.get("exit_code").uint(), 0);
    assert_eq!(done.get("missing").arr().len(), 0);
    assert_eq!(done.get("damaged_files").uint(), 0);
    assert_eq!(names(done.get("removed")), ["post.par2"]);
    let volumes: Vec<String> = [
        "post.vol00+1.par2",
        "post.vol01+2.par2",
        "post.vol03+4.par2",
    ]
    .iter()
    .flat_map(|name| ids_of_named(&source, name))
    .chain(ids_of_named(&source, "post.vol07+8.par2"))
    .collect();
    assert_eq!(
        rig.fetched_of(&volumes),
        0,
        "a clean post never asks for a recovery volume"
    );
    assert_eq!(
        rig.scratch.work().read_dir().unwrap().count(),
        0,
        "the work directory is gone"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn dod2_missing_articles_are_repaired_and_only_the_volumes_that_are_needed_are_fetched() {
    let case = "dod2-repair";
    let source = fixture_source(case, PART);
    let missing = [
        id_of(&source, "alpha.bin", 3),
        id_of(&source, "beta.bin", 2),
    ];
    let rig = Rig::start(
        source.clone(),
        Faults {
            missing: missing.clone().into(),
            ..Faults::default()
        },
        false,
    )
    .await;
    let run = rig.download(&["--json"]).await;
    assert_eq!(run.code(), 0, "{}", run.stderr());
    assert_eq!(tree_hashes(&rig.out_dir()), expected_outputs(case));
    let events = run.events();
    assert_eq!(
        transitions(&events),
        [
            "queued>downloading",
            "downloading>verifying",
            "verifying>downloading",
            "downloading>verifying",
            "verifying>repairing",
            "repairing>completed"
        ]
    );
    let planned = events
        .iter()
        .find(|event| event.event() == "repair_planned")
        .unwrap();
    assert_eq!(planned.get("blocks_needed").uint(), 4);
    assert_eq!(planned.get("blocks_available").uint(), 15);
    let done = events.last().unwrap();
    assert_eq!(done.get("exit_code").uint(), 0);
    assert_eq!(done.get("damaged_files").uint(), 2);
    assert_eq!(done.get("repair").get("slices_rebuilt").uint(), 4);
    assert_eq!(done.get("missing").arr().len(), 2);

    let fetched = |name: &str| rig.fetched_of(&ids_of_named(&source, name));
    let articles = |name: &str| ids_of_named(&source, name).len() as u64;
    assert_eq!(
        fetched("post.vol03+4.par2"),
        articles("post.vol03+4.par2"),
        "the one volume that holds the 4 blocks that are short is fetched, once"
    );
    for untouched in [
        "post.vol00+1.par2",
        "post.vol01+2.par2",
        "post.vol07+8.par2",
    ] {
        assert_eq!(fetched(untouched), 0, "{untouched} was not needed");
    }
    for id in &missing {
        assert_eq!(rig.server.stats().body_count(id), 1, "{id}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn dod2_corrupt_articles_are_repaired_like_missing_ones() {
    let case = "dod2-repair";
    let source = fixture_source(case, PART);
    let rig = Rig::start(
        source.clone(),
        Faults {
            corrupt: [id_of(&source, "alpha.bin", 3)].into(),
            bad_crc: [id_of(&source, "beta.bin", 2)].into(),
            ..Faults::default()
        },
        false,
    )
    .await;
    let run = rig.download(&["--json"]).await;
    assert_eq!(run.code(), 0, "{}", run.stderr());
    assert_eq!(tree_hashes(&rig.out_dir()), expected_outputs(case));
    let reasons: Vec<String> = run
        .events()
        .iter()
        .filter(|event| event.event() == "segment_missing")
        .map(|event| event.get("reason").str().to_owned())
        .collect();
    assert_eq!(reasons.len(), 2, "{reasons:?}");
    assert!(reasons.iter().all(|reason| reason.starts_with("corrupt_")));
    assert_eq!(
        run.last_event().get("repair").get("slices_rebuilt").uint(),
        4
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn dod2_damage_beyond_the_first_volume_takes_more_than_one() {
    let case = "dod2-repair";
    let source = fixture_source(case, PART);
    let rig = Rig::start(
        source.clone(),
        Faults {
            missing: [
                id_of(&source, "alpha.bin", 3),
                id_of(&source, "alpha.bin", 4),
                id_of(&source, "beta.bin", 2),
                id_of(&source, "gamma.txt", 1),
            ]
            .into(),
            ..Faults::default()
        },
        false,
    )
    .await;
    let run = rig.download(&["--json"]).await;
    assert_eq!(run.code(), 0, "{}", run.stderr());
    assert_eq!(tree_hashes(&rig.out_dir()), expected_outputs(case));
    let planned = run
        .events()
        .into_iter()
        .find(|event| event.event() == "repair_planned")
        .unwrap();
    assert_eq!(planned.get("blocks_needed").uint(), 7);
    let all_volumes: u64 = [
        "post.vol00+1.par2",
        "post.vol01+2.par2",
        "post.vol03+4.par2",
        "post.vol07+8.par2",
    ]
    .iter()
    .map(|name| rig.fetched_of(&ids_of_named(&source, name)))
    .sum();
    let every_article: u64 = [
        "post.vol00+1.par2",
        "post.vol01+2.par2",
        "post.vol03+4.par2",
        "post.vol07+8.par2",
    ]
    .iter()
    .map(|name| ids_of_named(&source, name).len() as u64)
    .sum();
    assert!(
        all_volumes > 0 && all_volumes < every_article,
        "{all_volumes} of {every_article}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn dod3_obfuscated_names_come_back_from_the_par2_metadata() {
    for case in ["dod3-obfuscated", "dod3-obfuscated-rar"] {
        let source = fixture_source(case, PART);
        let rig = Rig::plain(source).await;
        let run = rig.download(&["--json"]).await;
        assert_eq!(run.code(), 0, "{case}: {}", run.stderr());
        assert_eq!(
            tree_hashes(&rig.out_dir()),
            expected_outputs(case),
            "{case}"
        );
        let renamed: Vec<(String, String)> = run
            .events()
            .iter()
            .filter(|event| event.event() == "file_renamed")
            .map(|event| {
                (
                    event.get("from").str().to_owned(),
                    event.get("to").str().to_owned(),
                )
            })
            .collect();
        assert!(
            renamed
                .iter()
                .any(|(from, to)| from.len() == 24 && !to.contains("par2") && to.contains('.')),
            "{case}: no obfuscated name was renamed to a real one: {renamed:?}"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn dod4_a_multi_volume_stored_rar_is_extracted_and_its_volumes_and_par2_files_are_removed() {
    let case = "dod4-stored-multivolume";
    let rig = Rig::plain(fixture_source(case, PART)).await;
    let run = rig.download(&["--json"]).await;
    assert_eq!(run.code(), 0, "{}", run.stderr());
    assert_eq!(tree_hashes(&rig.out_dir()), expected_outputs(case));
    let events = run.events();
    assert_eq!(
        transitions(&events),
        [
            "queued>downloading",
            "downloading>verifying",
            "verifying>extracting",
            "extracting>completed"
        ]
    );
    let done = events.last().unwrap();
    assert_eq!(done.get("extracted_files").uint(), 3);
    assert_eq!(done.get("extracted_bytes").uint(), 224_000);
    assert_eq!(
        names(done.get("removed")),
        [
            "archive.par2",
            "archive.part1.rar",
            "archive.part2.rar",
            "archive.part3.rar",
            "archive.part4.rar"
        ]
    );
    assert_eq!(
        rig.scratch.work().read_dir().unwrap().count(),
        0,
        "the work directory is gone"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn dod4_keep_leaves_the_volumes_and_the_par2_index_beside_the_unpacked_files() {
    let case = "dod4-stored-multivolume";
    let rig = Rig::plain(fixture_source(case, PART)).await;
    let run = rig.download(&["--json", "--keep"]).await;
    assert_eq!(run.code(), 0, "{}", run.stderr());
    let kept: Vec<String> = tree_hashes(&rig.out_dir()).into_keys().collect();
    assert_eq!(
        kept,
        [
            "archive.par2",
            "archive.part1.rar",
            "archive.part2.rar",
            "archive.part3.rar",
            "archive.part4.rar",
            "movie.bin",
            "readme.txt",
            "sub/extra.bin"
        ]
    );
    let no_unpack = Rig::plain(fixture_source(case, PART)).await;
    let run = no_unpack.download(&["--json", "--no-unpack"]).await;
    assert_eq!(run.code(), 0, "{}", run.stderr());
    let left: Vec<String> = tree_hashes(&no_unpack.out_dir()).into_keys().collect();
    assert_eq!(
        left,
        [
            "archive.part1.rar",
            "archive.part2.rar",
            "archive.part3.rar",
            "archive.part4.rar"
        ],
        "--no-unpack leaves the archives packed and still drops the PAR2 files"
    );
}

/// A copy of the NZB with `<head><meta type="password">` after its root element.
fn nzb_with_password_meta(nzb: &str, password: &str) -> String {
    let at = nzb.find("<nzb").unwrap();
    let after = at + nzb[at..].find('>').unwrap() + 1;
    format!(
        "{}\n<head><meta type=\"password\">{password}</meta></head>{}",
        &nzb[..after],
        &nzb[after..]
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn dod5_a_password_protected_rar5_set_is_extracted_with_the_password_from_any_of_the_three_places()
 {
    for case in ["dod5-password-data", "dod5-password-headers"] {
        let password = fixture_password(case);
        let source = fixture_source(case, PART);

        let by_flag = Rig::plain(source.clone()).await;
        let run = by_flag.download(&["--json", "--password", &password]).await;
        assert_eq!(run.code(), 0, "{case} flag: {}", run.stderr());
        assert_eq!(
            tree_hashes(&by_flag.out_dir()),
            expected_outputs(case),
            "{case} flag"
        );

        let by_meta = Rig::plain(source.clone()).await;
        std::fs::write(
            by_meta.scratch.nzb(),
            nzb_with_password_meta(&source.nzb("news.test"), &password),
        )
        .unwrap();
        let run = by_meta.download(&["--json"]).await;
        assert_eq!(run.code(), 0, "{case} meta: {}", run.stderr());
        assert_eq!(
            tree_hashes(&by_meta.out_dir()),
            expected_outputs(case),
            "{case} meta"
        );

        let by_name = Rig::plain(source.clone()).await;
        let named = by_name
            .scratch
            .root
            .join(format!("post{{{{{password}}}}}.nzb"));
        std::fs::write(&named, source.nzb("news.test")).unwrap();
        let config = by_name.config(&by_name.setup());
        let mut args = by_name.download_args(&config, &[]);
        args[1] = named.display().to_string();
        let run = run_binary(args, Vec::new()).await;
        assert_eq!(run.code(), 0, "{case} file name: {}", run.stderr());
        assert_eq!(
            tree_hashes(&by_name.out_dir()),
            expected_outputs(case),
            "{case} file name, which the job name must not carry"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn dod5_the_flag_outranks_the_nzb_and_a_second_meta_password_is_tried_after_a_wrong_first() {
    let case = "dod5-password-data";
    let password = fixture_password(case);
    let source = fixture_source(case, PART);
    let rig = Rig::plain(source.clone()).await;
    let two = nzb_with_password_meta(
        &nzb_with_password_meta(&source.nzb("news.test"), &password),
        "not the password",
    );
    std::fs::write(rig.scratch.nzb(), two).unwrap();
    let run = rig.download(&["--json"]).await;
    assert_eq!(run.code(), 0, "{}", run.stderr());
    assert_eq!(tree_hashes(&rig.out_dir()), expected_outputs(case));

    let wrong_flag = Rig::plain(source.clone()).await;
    std::fs::write(
        wrong_flag.scratch.nzb(),
        nzb_with_password_meta(&source.nzb("news.test"), &password),
    )
    .unwrap();
    let run = wrong_flag
        .download(&["--json", "--password", "from the flag"])
        .await;
    assert_eq!(
        run.code(),
        0,
        "the NZB's password is tried after the flag's"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn dod5_a_wrong_or_missing_password_exits_5_and_loses_nothing() {
    for case in ["dod5-password-data", "dod5-password-headers"] {
        let rig = Rig::plain(fixture_source(case, PART)).await;
        let wrong = rig
            .download(&["--json", "--password", "not the password"])
            .await;
        assert_eq!(wrong.code(), 5, "{case}: {}", wrong.stderr());
        let failed = wrong.last_event();
        assert_eq!(failed.get("error").str(), "wrong_password");
        assert!(failed.get("message").str().contains("password is wrong"));
        assert!(failed.get("hint").str().contains("--password"));
        assert!(!rig.out_dir().exists(), "{case}: nothing was published");
        let kept = the_work_dir(&rig.scratch).expect("the files stay for another try");
        assert!(
            kept.join("files").read_dir().unwrap().count() >= 3,
            "{case}"
        );

        let missing = rig.download(&["--json"]).await;
        assert_eq!(missing.code(), 5, "{case}: {}", missing.stderr());
        let failed = missing.last_event();
        assert_eq!(failed.get("error").str(), "password_required");
        assert!(failed.get("message").str().contains("password is required"));
        assert!(failed.get("hint").str().contains("{{password}}"));
        let human = rig.download(&[]).await;
        assert_eq!(human.code(), 5);
        assert!(
            human.stderr().contains("password is required"),
            "{}",
            human.stderr()
        );

        let password = fixture_password(case);
        let again = rig.download(&["--json", "--password", &password]).await;
        assert_eq!(
            again.code(),
            0,
            "{case}: the same files, the right password"
        );
        assert_eq!(tree_hashes(&rig.out_dir()), expected_outputs(case));
        let resumed = again
            .events()
            .into_iter()
            .find(|event| event.event() == "resumed")
            .expect("the retry resumes the kept files");
        assert!(resumed.get("segments").uint() > 0);
        let asked: u64 = ids_of_named(&rig.source, "archive.part1.rar")
            .iter()
            .map(|id| rig.server.stats().body_count(id))
            .sum();
        assert_eq!(
            asked,
            ids_of_named(&rig.source, "archive.part1.rar").len() as u64,
            "{case}: three runs fetched each article once"
        );
    }
}

/// `PATH` with nothing on it, so a tool that is installed somewhere cannot be found.
fn empty_path(rig: &Rig) -> Vec<(String, String)> {
    let empty = rig.scratch.root.join("empty-path");
    std::fs::create_dir_all(&empty).unwrap();
    vec![("PATH".to_owned(), empty.display().to_string())]
}

#[tokio::test(flavor = "multi_thread")]
async fn dod9_compressed_rar5_and_solid_rar4_sets_are_extracted_without_external_tools() {
    for case in ["dod9-rar5-compressed", "dod9-rar4-solid"] {
        let rig = Rig::plain(fixture_source(case, PART)).await;
        let env = empty_path(&rig);
        assert!(
            std::process::Command::new("unrar")
                .env("PATH", &env[0].1)
                .output()
                .is_err(),
            "unrar must not be reachable"
        );
        let config = rig.config(&rig.setup());
        let run = run_binary(rig.download_args(&config, &[]), env).await;
        assert_eq!(run.code(), 0, "{case}: {}", run.stderr());
        assert_eq!(
            tree_hashes(&rig.out_dir()),
            expected_outputs(case),
            "{case}"
        );
        let done = run.last_event();
        assert_eq!(done.get("extracted_files").uint(), 2, "{case}");
    }
}

const SLICE: usize = 8_000;

/// The dod2 post with a long file after the damaged ones, so a job that fails fast has
/// something it visibly did not fetch.
fn post_with_a_long_tail() -> fusenet_testserver::ArticleSource {
    let mut files = fixture_files("dod2-repair");
    files.push(("tail.bin".to_owned(), noise(99, 800_000)));
    fusenet_testserver::ArticleSource::Files {
        files,
        part_size: PART,
    }
}

/// Slices of 8000 bytes that losing the 1-based `parts` of a file of `length` bytes damages.
fn damaged_slices(length: usize, parts: &[u32]) -> usize {
    let mut slices = std::collections::BTreeSet::new();
    for &part in parts {
        let start = (part as usize - 1) * PART;
        let end = (part as usize * PART).min(length);
        slices.extend(start / SLICE..=(end - 1) / SLICE);
    }
    slices.len()
}

#[tokio::test(flavor = "multi_thread")]
async fn dod6_an_unrepairable_post_fails_fast_and_says_how_many_blocks_it_needed() {
    let source = post_with_a_long_tail();
    let alpha = ids_of_named(&source, "alpha.bin");
    let rig = Rig::start(
        source.clone(),
        Faults {
            missing: alpha.iter().cloned().collect(),
            slow_bytes_per_sec: Some(2_000_000),
            ..Faults::default()
        },
        false,
    )
    .await;
    let run = rig.download(&["--json"]).await;
    assert_eq!(run.code(), 4, "{}", run.stderr());
    let failed = run.last_event();
    assert_eq!(failed.event(), "failed");
    assert_eq!(failed.get("error").str(), "unrepairable");
    assert_eq!(
        failed.get("message").str(),
        "repair needs 19 recovery blocks and the post offers 15"
    );
    assert!(failed.get("hint").str().contains("work directory"));
    let tail = ids_of_named(&source, "tail.bin");
    let fetched_tail = rig.fetched_of(&tail);
    assert!(
        fetched_tail < tail.len() as u64 / 4,
        "the job failed fast: {fetched_tail} of {} tail articles were fetched",
        tail.len()
    );
    assert_eq!(
        rig.fetched_of(&ids_of_named(&source, "post.vol07+8.par2")),
        0,
        "no recovery volume was fetched for a repair that cannot work"
    );
    assert!(!rig.out_dir().exists());
    assert!(
        the_work_dir(&rig.scratch).is_some(),
        "the files stay for a look"
    );

    let human = rig.download(&[]).await;
    assert_eq!(human.code(), 4);
    assert!(
        human
            .stderr()
            .contains("fusenet: repair needs 19 recovery blocks and the post offers 15\n"),
        "{}",
        human.stderr()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn dod6_holes_that_outnumber_the_blocks_fail_fast_too() {
    let source = post_with_a_long_tail();
    let lost: Vec<u32> = (1..=15).step_by(2).collect();
    let needed = damaged_slices(150_000, &lost);
    assert!(
        needed > 15,
        "the scenario must exceed the 15 blocks: {needed}"
    );
    let rig = Rig::start(
        source.clone(),
        Faults {
            missing: lost
                .iter()
                .map(|&part| id_of(&source, "alpha.bin", part))
                .collect(),
            slow_bytes_per_sec: Some(2_000_000),
            ..Faults::default()
        },
        false,
    )
    .await;
    let run = rig.download(&["--json"]).await;
    assert_eq!(run.code(), 4, "{}", run.stderr());
    let failed = run.last_event();
    assert_eq!(failed.get("error").str(), "unrepairable");
    assert_eq!(
        failed.get("message").str(),
        format!("repair needs {needed} recovery blocks and the post offers 15")
    );
    let tail = ids_of_named(&source, "tail.bin");
    assert!(rig.fetched_of(&tail) < tail.len() as u64 / 4);
}

#[tokio::test(flavor = "multi_thread")]
async fn dod6_damage_the_blocks_cover_does_not_fail_fast() {
    let source = post_with_a_long_tail();
    let rig = Rig::start(
        source.clone(),
        Faults {
            missing: [id_of(&source, "alpha.bin", 3)].into(),
            ..Faults::default()
        },
        false,
    )
    .await;
    let run = rig.download(&["--json"]).await;
    assert_eq!(run.code(), 0, "{}", run.stderr());
    let tail = ids_of_named(&source, "tail.bin");
    assert_eq!(rig.fetched_of(&tail), tail.len() as u64);
}
