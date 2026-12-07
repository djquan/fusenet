//! The project's nine definition-of-done items, each through the real `fusenet`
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

use crate::support;

use std::collections::{BTreeMap, HashSet};
use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};
use std::time::Duration;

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

const DOD2_VOLUMES: [&str; 4] = [
    "post.vol00+1.par2",
    "post.vol01+2.par2",
    "post.vol03+4.par2",
    "post.vol07+8.par2",
];

/// Runs dod2-repair with `missing` answered `430`, expecting exit 0 and the posted bytes, and
/// returns the events and how many times the server was asked for an article of each recovery
/// volume, answered or not.
async fn dod2_with_missing(missing: Vec<String>) -> (Vec<Json>, Vec<(&'static str, u64)>) {
    let case = "dod2-repair";
    let source = fixture_source(case, PART);
    let rig = Rig::start(
        source.clone(),
        Faults {
            missing: missing.into_iter().collect(),
            ..Faults::default()
        },
        false,
    )
    .await;
    let run = rig.download(&["--json"]).await;
    assert_eq!(run.code(), 0, "{}", run.stdout());
    assert_eq!(tree_hashes(&rig.out_dir()), expected_outputs(case));
    let fetched = DOD2_VOLUMES
        .iter()
        .map(|&name| (name, rig.fetched_of(&ids_of_named(&source, name))))
        .collect();
    (run.events(), fetched)
}

#[tokio::test(flavor = "multi_thread")]
async fn dod2_a_lost_index_alone_is_verified_by_the_smallest_recovery_volume_in_its_place() {
    let source = fixture_source("dod2-repair", PART);
    let (events, fetched) = dod2_with_missing(ids_of_named(&source, "post.par2")).await;
    assert_eq!(
        transitions(&events),
        [
            "queued>downloading",
            "downloading>verifying",
            "verifying>downloading",
            "downloading>verifying",
            "verifying>completed"
        ]
    );
    assert_eq!(
        fetched,
        [
            ("post.vol00+1.par2", 1),
            ("post.vol01+2.par2", 0),
            ("post.vol03+4.par2", 0),
            ("post.vol07+8.par2", 0)
        ]
    );
    let done = events.last().unwrap();
    assert_eq!(done.get("exit_code").uint(), 0);
    assert_eq!(done.get("damaged_files").uint(), 0);
    assert_eq!(names(done.get("skipped")), &DOD2_VOLUMES[1..]);
    assert!(
        events.iter().all(|event| event.event() != "warning"),
        "{events:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn dod2_a_lost_index_and_a_hole_are_repaired_with_a_recovery_volume_in_the_index_s_place() {
    let source = fixture_source("dod2-repair", PART);
    let mut missing = ids_of_named(&source, "post.par2");
    missing.push(id_of(&source, "alpha.bin", 3));
    let (events, fetched) = dod2_with_missing(missing).await;
    assert_eq!(
        transitions(&events),
        [
            "queued>downloading",
            "downloading>verifying",
            "verifying>downloading",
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
    assert_eq!(planned.get("blocks_needed").uint(), 2);
    assert_eq!(
        planned.get("blocks_available").uint(),
        15,
        "the volume in the index's place offers its block too"
    );
    assert_eq!(
        fetched,
        [
            ("post.vol00+1.par2", 1),
            ("post.vol01+2.par2", 2),
            ("post.vol03+4.par2", 0),
            ("post.vol07+8.par2", 0)
        ],
        "the stand-in's block and the cheapest volume that makes up the other"
    );
    let done = events.last().unwrap();
    assert_eq!(done.get("damaged_files").uint(), 1);
    assert_eq!(done.get("repair").get("slices_rebuilt").uint(), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn dod2_a_recovery_volume_that_is_gone_gives_way_to_the_next_cheapest() {
    let source = fixture_source("dod2-repair", PART);
    let mut missing = ids_of_named(&source, "post.vol01+2.par2");
    missing.push(id_of(&source, "alpha.bin", 3));
    let (events, fetched) = dod2_with_missing(missing).await;
    assert_eq!(
        fetched,
        [
            ("post.vol00+1.par2", 0),
            ("post.vol01+2.par2", 2),
            ("post.vol03+4.par2", 4),
            ("post.vol07+8.par2", 0)
        ],
        "vol01+2 is asked for once and gives nothing, so vol03+4 makes up its 2 blocks"
    );
    let done = events.last().unwrap();
    assert_eq!(done.get("repair").get("slices_rebuilt").uint(), 2);
    assert_eq!(
        done.get("missing").arr().len(),
        3,
        "the hole and vol01+2's two articles"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn dod2_a_lost_index_whose_first_stand_in_is_gone_too_takes_the_next_volume() {
    let source = fixture_source("dod2-repair", PART);
    let mut missing = ids_of_named(&source, "post.par2");
    missing.extend(ids_of_named(&source, "post.vol00+1.par2"));
    missing.push(id_of(&source, "alpha.bin", 3));
    let (events, fetched) = dod2_with_missing(missing).await;
    assert_eq!(
        fetched,
        [
            ("post.vol00+1.par2", 1),
            ("post.vol01+2.par2", 2),
            ("post.vol03+4.par2", 0),
            ("post.vol07+8.par2", 0)
        ],
        "vol00+1 gives nothing, so vol01+2 stands in for the index and holds the 2 blocks the hole needs"
    );
    assert_eq!(
        events
            .last()
            .unwrap()
            .get("repair")
            .get("slices_rebuilt")
            .uint(),
        2
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn dod2_a_post_with_no_par2_files_is_vouched_for_by_its_articles_alone() {
    let case = "dod2-repair";
    let payload: Vec<(String, Vec<u8>)> = fixture_files(case)
        .into_iter()
        .filter(|(name, _)| !name.ends_with(".par2"))
        .collect();
    let source = fusenet_testserver::ArticleSource::Files {
        files: payload,
        part_size: PART,
    };
    let rig = Rig::plain(source.clone()).await;
    let run = rig.download(&["--json"]).await;
    assert_eq!(run.code(), 0, "{}", run.stdout());
    assert_eq!(tree_hashes(&rig.out_dir()), expected_outputs(case));
    assert_eq!(
        transitions(&run.events()),
        [
            "queued>downloading",
            "downloading>verifying",
            "verifying>completed"
        ]
    );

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
    assert_eq!(run.code(), 4, "{}", run.stdout());
    let failed = run.last_event();
    assert_eq!(failed.event(), "failed");
    assert!(
        failed
            .get("message")
            .str()
            .contains("1 of 25 segments is missing and no PAR2 data covers the loss"),
        "{failed:?}"
    );
    assert!(
        transitions(&run.events())
            .iter()
            .all(|step| step != "verifying>downloading"),
        "nothing to fetch in the index's place"
    );
}

/// dod2-repair's volumes under names that give no block count, numbered by size, and no file
/// named as the index, as some posters upload a set: `vol-01` holds 1 block, `vol-04` holds 8.
const UNCOUNTED: [(&str, &str); 4] = [
    ("post.vol00+1.par2", "post.vol-01.par2"),
    ("post.vol01+2.par2", "post.vol-02.par2"),
    ("post.vol03+4.par2", "post.vol-03.par2"),
    ("post.vol07+8.par2", "post.vol-04.par2"),
];

/// Runs the uncounted post with `missing` (articles named by file and part) answered `430`,
/// expecting exit 0 and the posted bytes, and returns the events and how many times the server
/// was asked for an article of each volume.
async fn uncounted_with_missing(missing: &[(&str, u32)]) -> (Vec<Json>, Vec<(&'static str, u64)>) {
    let files = fixture_files("dod2-repair")
        .into_iter()
        .filter(|(name, _)| name != "post.par2")
        .map(|(name, bytes)| {
            let renamed = UNCOUNTED
                .iter()
                .find(|(from, _)| *from == name)
                .map_or(name, |(_, to)| (*to).to_owned());
            (renamed, bytes)
        })
        .collect();
    let source = fusenet_testserver::ArticleSource::Files {
        files,
        part_size: PART,
    };
    let rig = Rig::start(
        source.clone(),
        Faults {
            missing: missing
                .iter()
                .map(|&(name, part)| id_of(&source, name, part))
                .collect(),
            ..Faults::default()
        },
        false,
    )
    .await;
    let run = rig.download(&["--json"]).await;
    assert_eq!(run.code(), 0, "{}", run.stdout());
    assert_eq!(tree_hashes(&rig.out_dir()), expected_outputs("dod2-repair"));
    let fetched = UNCOUNTED
        .iter()
        .map(|&(_, name)| (name, rig.fetched_of(&ids_of_named(&source, name))))
        .collect();
    (run.events(), fetched)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_post_whose_volume_names_give_no_count_fetches_its_smallest_volume_as_the_index() {
    let (events, fetched) = uncounted_with_missing(&[]).await;
    assert_eq!(
        fetched,
        [
            ("post.vol-01.par2", 1),
            ("post.vol-02.par2", 0),
            ("post.vol-03.par2", 0),
            ("post.vol-04.par2", 0)
        ]
    );
    let done = events.last().unwrap();
    assert_eq!(
        names(done.get("skipped")),
        ["post.vol-02.par2", "post.vol-03.par2", "post.vol-04.par2"]
    );
    assert!(
        done.get("skipped")
            .arr()
            .iter()
            .all(|file| matches!(file.get("recovery_blocks"), Json::Null)),
        "no name says how many blocks: {done:?}"
    );

    let (events, fetched) = uncounted_with_missing(&[("alpha.bin", 3)]).await;
    assert_eq!(
        fetched,
        [
            ("post.vol-01.par2", 1),
            ("post.vol-02.par2", 2),
            ("post.vol-03.par2", 0),
            ("post.vol-04.par2", 0)
        ],
        "the hole needs 2 blocks: vol-01's and one more from the smallest volume after it"
    );
    let done = events.last().unwrap();
    assert_eq!(done.get("damaged_files").uint(), 1);
    assert_eq!(done.get("repair").get("slices_rebuilt").uint(), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_post_whose_volume_names_give_no_count_and_whose_smallest_is_lost_takes_the_next() {
    let (events, fetched) =
        uncounted_with_missing(&[("post.vol-01.par2", 1), ("alpha.bin", 3)]).await;
    assert_eq!(
        fetched,
        [
            ("post.vol-01.par2", 1),
            ("post.vol-02.par2", 2),
            ("post.vol-03.par2", 0),
            ("post.vol-04.par2", 0)
        ],
        "vol-02 stands in for the lost vol-01 and holds the 2 blocks the hole needs"
    );
    let done = events.last().unwrap();
    assert_eq!(done.get("repair").get("slices_rebuilt").uint(), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_summary_gives_the_blocks_names_count_and_how_many_volumes_names_do_not() {
    let files = fixture_files("dod2-repair")
        .into_iter()
        .map(|(name, bytes)| {
            let renamed = UNCOUNTED[2..]
                .iter()
                .find(|(from, _)| *from == name)
                .map_or(name, |(_, to)| (*to).to_owned());
            (renamed, bytes)
        })
        .collect();
    let rig = Rig::plain(fusenet_testserver::ArticleSource::Files {
        files,
        part_size: PART,
    })
    .await;
    let run = rig.download(&[]).await;
    assert_eq!(run.code(), 0, "{}", run.stderr());
    assert!(
        run.stdout().lines().any(|line| line
            == "Left 4 PAR2 recovery volumes (3 blocks, plus 2 volumes whose names do not say how many blocks) on the server; nothing needed them"),
        "{}",
        run.stdout()
    );

    let files = fixture_files("dod2-repair")
        .into_iter()
        .map(|(name, bytes)| {
            let renamed = UNCOUNTED
                .iter()
                .find(|(from, _)| *from == name)
                .map_or(name, |(_, to)| (*to).to_owned());
            (renamed, bytes)
        })
        .collect();
    let rig = Rig::plain(fusenet_testserver::ArticleSource::Files {
        files,
        part_size: PART,
    })
    .await;
    let run = rig.download(&[]).await;
    assert_eq!(run.code(), 0, "{}", run.stderr());
    assert!(
        run.stdout().lines().any(|line| line
            == "Left 4 PAR2 recovery volumes (4 volumes whose names do not say how many blocks) on the server; nothing needed them"),
        "no name counts a block, so no count is given: {}",
        run.stdout()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn block_counts_in_names_too_large_to_add_up_in_32_bits_are_summed_whole() {
    let huge = [
        ("post.vol00+1.par2", "post.vol00+4294967295.par2"),
        ("post.vol01+2.par2", "post.vol01+4294967295.par2"),
    ];
    let files = fixture_files("dod2-repair")
        .into_iter()
        .map(|(name, bytes)| {
            let renamed = huge
                .iter()
                .find(|(from, _)| *from == name)
                .map_or(name, |(_, to)| (*to).to_owned());
            (renamed, bytes)
        })
        .collect();
    let rig = Rig::plain(fusenet_testserver::ArticleSource::Files {
        files,
        part_size: PART,
    })
    .await;
    let run = rig.download(&[]).await;
    assert_eq!(run.code(), 0, "{}", run.stderr());
    assert!(
        run.stdout().lines().any(|line| line
            == "Left 4 PAR2 recovery volumes (8589934602 blocks) on the server; nothing needed them"),
        "{}",
        run.stdout()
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

/// The warning when dod3-obfuscated's index alone is lost.
const LOST_INDEX: &str = "1 file (1 segment) never arrived and its name gave no clue; every file the PAR2 set describes is complete, no PAR2 index arrived, and the lost file is no larger than the PAR2 files that did, so it was likely the PAR2 index";

/// dod3-obfuscated's index, 96f72c4a380183fa56cb8b87, under its hex name.
const OBFUSCATED_INDEX: &str = "96f72c4a380183fa56cb8b87";

/// Downloads dod3-obfuscated with `extra` posted after its files and every article of the files
/// named in `lost` answered `430`, expecting exit 0 and the case's files.
async fn obfuscated_with_lost(extra: &[(&str, usize)], lost: &[&str], args: &[&str]) -> Run {
    obfuscated_with_lost_from(extra, lost, |nzb| nzb, args).await
}

/// [`obfuscated_with_lost`], from the NZB that `edit` makes of the server's.
async fn obfuscated_with_lost_from(
    extra: &[(&str, usize)],
    lost: &[&str],
    edit: impl FnOnce(String) -> String,
    args: &[&str],
) -> Run {
    let (rig, run) = obfuscated_run(extra, lost, edit, args).await;
    assert_eq!(run.code(), 0, "{}\n{}", run.stdout(), run.stderr());
    assert_eq!(
        tree_hashes(&rig.out_dir()),
        expected_outputs("dod3-obfuscated")
    );
    run
}

/// Downloads dod3-obfuscated with `extra` posted after its files, every article of the files
/// named in `lost` answered `430`, and the NZB that `edit` makes of the server's.
async fn obfuscated_run(
    extra: &[(&str, usize)],
    lost: &[&str],
    edit: impl FnOnce(String) -> String,
    args: &[&str],
) -> (Rig, Run) {
    let case = "dod3-obfuscated";
    let mut files = fixture_files(case);
    files.extend(
        extra
            .iter()
            .map(|&(name, length)| (name.to_owned(), vec![0x5a; length])),
    );
    let source = fusenet_testserver::ArticleSource::Files {
        files,
        part_size: PART,
    };
    let rig = Rig::start(
        source.clone(),
        Faults {
            missing: lost
                .iter()
                .flat_map(|name| ids_of_named(&source, name))
                .collect(),
            ..Faults::default()
        },
        false,
    )
    .await;
    let nzb = std::fs::read_to_string(rig.scratch.nzb()).unwrap();
    std::fs::write(rig.scratch.nzb(), edit(nzb)).unwrap();
    let run = rig.download(args).await;
    (rig, run)
}

/// `nzb` with `edit` applied to the `<file>` element of the file it names `name`.
fn edit_file(nzb: &str, name: &str, edit: impl FnOnce(&str) -> String) -> String {
    let named = nzb.find(&format!("&quot;{name}&quot;")).unwrap();
    let start = nzb[..named].rfind("<file ").unwrap();
    let end = named + nzb[named..].find("</file>").unwrap();
    format!("{}{}{}", &nzb[..start], edit(&nzb[start..end]), &nzb[end..])
}

#[tokio::test(flavor = "multi_thread")]
async fn dod3_a_lost_file_is_not_called_the_likely_index_when_the_nzb_does_not_give_its_size() {
    let unsized_index = |nzb: String| {
        edit_file(&nzb, OBFUSCATED_INDEX, |file| {
            let start = file.find("bytes=\"").unwrap() + "bytes=\"".len();
            let end = start + file[start..].find('"').unwrap();
            format!("{}0{}", &file[..start], &file[end..])
        })
    };
    let a_second_article_unlisted = |nzb: String| {
        edit_file(&nzb, OBFUSCATED_INDEX, |file| {
            file.replace("(1/1)", "(1/2)")
        })
    };
    for (edit, segments) in [
        (&unsized_index as &dyn Fn(String) -> String, 1),
        (&a_second_article_unlisted, 2),
    ] {
        let run = obfuscated_with_lost_from(&[], &[OBFUSCATED_INDEX], edit, &["--json"]).await;
        let uncovered: Vec<String> = warnings_of(&run)
            .into_iter()
            .filter(|(kind, _)| kind == "uncovered_segments_missing")
            .map(|(_, message)| message)
            .collect();
        assert_eq!(
            uncovered,
            [format!(
                "1 file ({segments} segment{}) never arrived and its name gave no clue; every file the PAR2 set describes is complete, so it was likely a PAR2 file, or payload the set does not cover",
                if segments == 1 { "" } else { "s" }
            )]
        );
    }
}

/// dod3-obfuscated's beta.bin, 70,000 bytes in seven articles, under its hex name.
const OBFUSCATED_BETA: &str = "8673782a7e8b6929747c3fce";

#[tokio::test(flavor = "multi_thread")]
async fn dod3_a_lost_file_whose_subject_gives_no_total_is_not_known_to_be_smaller_than_its_listing()
{
    let beta_truncated_without_a_total = |nzb: String| {
        edit_file(&nzb, OBFUSCATED_BETA, |file| {
            file.replace(" yEnc (1/7)", " yEnc")
                .lines()
                .filter(|line| !line.contains("number=\"7\""))
                .collect::<Vec<_>>()
                .join("\n")
        })
    };
    let (_rig, run) = obfuscated_run(
        &[("extra.mkv", 200_000)],
        &[OBFUSCATED_BETA, "extra.mkv"],
        beta_truncated_without_a_total,
        &["--json"],
    )
    .await;
    assert_eq!(run.code(), 4, "{}\n{}", run.stdout(), run.stderr());
    let failed = run.last_event();
    assert_eq!(failed.get("error").str(), "incomplete");
    assert!(
        failed.get("message").str().starts_with("20 of "),
        "beta.bin was rebuilt in its hex name's place, though the NZB lists six of its seven \
         articles, so extra.mkv is what is missing: {}",
        failed.get("message").str()
    );
}

fn warnings_of(run: &Run) -> Vec<(String, String)> {
    run.events()
        .iter()
        .filter(|event| event.event() == "warning")
        .map(|event| {
            (
                event.get("kind").str().to_owned(),
                event.get("message").str().to_owned(),
            )
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn dod3_an_obfuscated_post_whose_index_is_lost_is_complete_when_its_volumes_build_the_set() {
    let run = obfuscated_with_lost(&[], &[OBFUSCATED_INDEX], &["--json"]).await;
    let done = run.last_event();
    assert_eq!(done.get("damaged_files").uint(), 0);
    assert_eq!(
        done.get("missing").arr().len(),
        1,
        "the index's article is still reported missing"
    );
    assert_eq!(done.get("uncovered_missing_segments").uint(), 1);
    assert_eq!(
        warnings_of(&run),
        [(
            "uncovered_segments_missing".to_owned(),
            LOST_INDEX.to_owned()
        )]
    );

    let run = obfuscated_with_lost(&[], &[OBFUSCATED_INDEX], &[]).await;
    assert_said_once(&run, LOST_INDEX);
}

/// A human run prints `warning` once, as a warning on stderr, and the summary does not repeat it.
fn assert_said_once(run: &Run, warning: &str) {
    let warned = format!("warning: {warning}");
    let said: Vec<&str> = run
        .stderr()
        .lines()
        .chain(run.stdout().lines())
        .filter(|line| line.contains(warning))
        .collect();
    assert_eq!(
        said,
        [warned.as_str()],
        "{}\n{}",
        run.stdout(),
        run.stderr()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn dod3_lost_files_whose_names_give_no_clue_are_called_likely_par2_or_uncovered_payload() {
    let run = obfuscated_with_lost(
        &[("0f1e2d3c4b5a69788796a5b4", 2 * PART)],
        &[OBFUSCATED_INDEX, "0f1e2d3c4b5a69788796a5b4"],
        &["--json"],
    )
    .await;
    assert_eq!(run.last_event().get("uncovered_missing_segments").uint(), 3);
    assert_eq!(
        warnings_of(&run),
        [(
            "uncovered_segments_missing".to_owned(),
            "2 files (3 segments) never arrived and their names gave no clue; every file the PAR2 set describes is complete, so they were likely PAR2 files, or payload the set does not cover".to_owned()
        )]
    );

    let run = obfuscated_with_lost(
        &[("0f1e2d3c4b5a69788796a5b4", 2 * PART)],
        &["0f1e2d3c4b5a69788796a5b4"],
        &[],
    )
    .await;
    assert_said_once(
        &run,
        "1 file (2 segments) never arrived and its name gave no clue; every file the PAR2 set describes is complete, so it was likely a PAR2 file, or payload the set does not cover",
    );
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
/// something it visibly did not fetch. The fail-fast tests have the server hold every article of
/// that file, so a job that waited for them would never end: only one that fails without them
/// does, with no more of them asked for than it has connections.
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
            hold: ids_of_named(&source, "tail.bin").into_iter().collect(),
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
            hold: ids_of_named(&source, "tail.bin").into_iter().collect(),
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

/// Runs the binary with piped stdout, and kills it with SIGKILL `delay` after the first line
/// that `trigger` accepts. Returns the exit code, which is `None` when the signal ended it, and
/// so says whether the kill landed before the job finished. Blocks.
fn run_and_kill(args: &[String], trigger: impl Fn(&Json) -> bool, delay: Duration) -> Option<i32> {
    let mut child = Command::new(fusenet_binary())
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut killed = false;
    for line in BufReader::new(child.stdout.take().unwrap()).lines() {
        let Ok(line) = line else { break };
        if !killed && trigger(&Json::parse(&line)) {
            let until = std::time::Instant::now() + delay;
            while std::time::Instant::now() < until {
                std::hint::spin_loop();
            }
            let _ = child.kill();
            killed = true;
        }
    }
    child.wait().unwrap().code()
}

/// What the job's output directory holds, if it has one.
fn out_tree_if_any(rig: &Rig) -> Option<BTreeMap<String, String>> {
    rig.out_dir().is_dir().then(|| tree_hashes(&rig.out_dir()))
}

/// What a killed run left: its output directory, and whether anything of its job is still in
/// the work directory (a job directory, or the record of a finished one being deleted).
struct Left {
    output: Option<BTreeMap<String, String>>,
    job: bool,
}

fn what_the_dead_run_left(rig: &Rig) -> Left {
    let job = std::fs::read_dir(rig.scratch.work()).is_ok_and(|entries| {
        entries.filter_map(Result::ok).any(|entry| {
            let path = entry.path();
            path.extension().is_none_or(|ext| ext != "removing") || path.join("published").is_file()
        })
    });
    Left {
        output: out_tree_if_any(rig),
        job,
    }
}

/// Checks the rerun of a killed run and returns whether it found the job finished. It exits 0
/// whenever the dead run left anything of its job: a job to continue, or the record of one that
/// had finished. Exit 2 (`output_exists`) is right only when the dead run had finished in full
/// and the kill came before it could exit, which a rerun cannot tell from a second download.
fn check_rerun(left: &Left, rerun: &Run, expected: &BTreeMap<String, String>, when: &str) -> bool {
    let whole = left.output.as_ref() == Some(expected);
    match rerun.code() {
        0 => {}
        2 if whole && !left.job => return false,
        other => panic!(
            "{when}: the rerun exited {other} (the dead run left its job: {}, a whole output: {whole}): {}",
            left.job,
            rerun.stderr()
        ),
    }
    let completed = rerun
        .events()
        .into_iter()
        .find(|event| event.event() == "completed")
        .unwrap_or_else(|| panic!("{when}: no completed event"));
    let earlier = *completed.get("finished_earlier") == Json::Bool(true);
    if earlier {
        assert!(
            whole,
            "{when}: a job whose output was not whole was taken for finished"
        );
        assert!(completed.get("servers").arr().is_empty(), "{when}");
    }
    earlier
}

fn enters(state: &'static str) -> impl Fn(&Json) -> bool {
    move |event| event.event() == "state" && event.get("to").str() == state
}

/// Kills the binary at the start of a post-processing stage, a few milliseconds one way or the
/// other, many times over fresh posts, and runs the same command again each time. However far
/// the job got, the rerun must finish with the right bytes, and no article of the post may be
/// fetched twice: the work directory a dead run leaves is the download as it was. How many kills
/// land inside the stage depends on the machine; the crash-points build lands one at the start
/// of each stage every time (`dod7_a_crash_as_each_stage_begins_*`).
async fn kill_after_the_download(case: &str, stage: &'static str, flags: &[&str]) -> usize {
    let mut random = Seeded(20_261_202);
    let mut landed = 0;
    for attempt in 0..16 {
        let rig = Rig::plain(fixture_source(case, PART)).await;
        let config = rig.config(&rig.setup());
        let args = rig.download_args(&config, flags);
        let delay = Duration::from_micros(random.between(0, 4_000));
        let first = {
            let args = args.clone();
            tokio::task::spawn_blocking(move || run_and_kill(&args, enters(stage), delay))
                .await
                .unwrap()
        };
        if first.is_none() {
            landed += 1;
            let left = what_the_dead_run_left(&rig);
            let rerun = run_binary(args, Vec::new()).await;
            let when = format!("{case} attempt {attempt}, killed {delay:?} after {stage}");
            check_rerun(&left, &rerun, &expected_outputs(case), &when);
        } else {
            assert_eq!(first, Some(0), "{case} attempt {attempt}");
        }
        assert_eq!(
            tree_hashes(&rig.out_dir()),
            expected_outputs(case),
            "{case} attempt {attempt}"
        );
        let twice: Vec<_> = rig
            .server
            .stats()
            .bodies
            .iter()
            .filter(|(_, count)| **count > 1)
            .map(|(id, _)| id.clone())
            .collect();
        assert!(
            twice.is_empty(),
            "{case} attempt {attempt}: articles fetched twice: {twice:?}"
        );
        assert_eq!(
            std::fs::read_dir(rig.scratch.work()).unwrap().count(),
            0,
            "{case} attempt {attempt}: the finished job removes its work directory"
        );
    }
    println!("{case}: {landed} of 16 kills landed before the job finished");
    landed
}

#[tokio::test(flavor = "multi_thread")]
async fn dod7_a_kill_in_the_middle_of_the_download_of_a_post_that_unpacks_resumes_without_refetching()
 {
    let case = "dod4-stored-multivolume";
    let source = fixture_source(case, PART);
    let articles: u64 = [
        "archive.par2",
        "archive.part1.rar",
        "archive.part2.rar",
        "archive.part3.rar",
        "archive.part4.rar",
    ]
    .iter()
    .map(|name| ids_of_named(&source, name).len() as u64)
    .sum();
    let pace = Faults {
        slow_bytes_per_sec: Some(150_000),
        ..Faults::default()
    };
    // The server holds the last article of the last volume, so the run cannot finish before the
    // kill, which waits for 22 requests and for the journal to have written 8 of them.
    let last = ids_of_named(&source, "archive.part4.rar").pop().unwrap();
    let held = holding(&pace, [last]);
    let rig = Rig::start(source.clone(), held, false).await;
    let config = rig.config(&rig.setup());
    let args = rig.download_args(&config, &[]);
    let mut child = Command::new(fusenet_binary())
        .args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let deadline = std::time::Instant::now() + PATIENCE;
    while rig.server.stats().total_bodies() < 22
        || the_work_dir(&rig.scratch).is_none_or(|work| recorded_segments(&work) < 8)
    {
        assert!(child.try_wait().unwrap().is_none(), "it ended on its own");
        assert!(std::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    child.kill().unwrap();
    child.wait().unwrap();
    let target = rig.server.stats().total_bodies();
    assert!(!rig.out_dir().exists());

    rig.server.set_faults(pace);
    let rerun = run_binary(args, Vec::new()).await;
    assert_eq!(rerun.code(), 0, "{}", rerun.stderr());
    assert_eq!(tree_hashes(&rig.out_dir()), expected_outputs(case));
    let resumed = rerun
        .events()
        .into_iter()
        .find(|event| event.event() == "resumed")
        .expect("the rerun continues the dead run");
    let kept = resumed.get("segments").uint();
    let fetched = rig.server.stats().total_bodies();
    println!("{kept} segments resumed; {fetched} requests for {articles} articles");
    assert!(kept >= 8, "only {kept} segments were resumed");
    assert!(
        fetched - articles <= target - kept + 4,
        "{} articles were fetched again; the dead run's journal held {kept} of its {target} requests",
        fetched - articles
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn dod7_a_kill_while_verifying_or_unpacking_loses_nothing_and_the_rerun_fetches_nothing() {
    let mut landed = 0;
    for (case, stage) in [
        ("dod3-obfuscated-rar", "verifying"),
        ("dod3-obfuscated-rar", "extracting"),
        ("dod4-stored-multivolume", "extracting"),
        ("dod5-password-headers", "extracting"),
    ] {
        let password = if case.starts_with("dod5") {
            fixture_password(case)
        } else {
            String::new()
        };
        let mut flags: Vec<&str> = Vec::new();
        if !password.is_empty() {
            flags.extend(["--password", &password]);
        }
        landed += kill_after_the_download(case, stage, &flags).await;
    }
    println!("{landed} of 64 kills landed inside post-processing");
}

#[tokio::test(flavor = "multi_thread")]
async fn dod7_a_kill_while_repairing_leaves_a_download_the_rerun_repairs_without_fetching() {
    let case = "dod2-repair";
    let mut random = Seeded(20_261_203);
    let mut landed = 0;
    for attempt in 0..16 {
        let source = fixture_source(case, PART);
        let missing: HashSet<String> = [
            id_of(&source, "alpha.bin", 3),
            id_of(&source, "beta.bin", 2),
        ]
        .into();
        let rig = Rig::start(
            source.clone(),
            Faults {
                missing: missing.clone(),
                ..Faults::default()
            },
            false,
        )
        .await;
        let config = rig.config(&rig.setup());
        let args = rig.download_args(&config, &[]);
        let delay = Duration::from_micros(random.between(0, 3_000));
        let first = {
            let args = args.clone();
            tokio::task::spawn_blocking(move || run_and_kill(&args, enters("repairing"), delay))
                .await
                .unwrap()
        };
        if first.is_none() {
            landed += 1;
            let left = what_the_dead_run_left(&rig);
            let rerun = run_binary(args, Vec::new()).await;
            let when = format!("attempt {attempt}, killed {delay:?} after repairing");
            check_rerun(&left, &rerun, &expected_outputs(case), &when);
        }
        assert_eq!(
            tree_hashes(&rig.out_dir()),
            expected_outputs(case),
            "attempt {attempt}"
        );
        let stats = rig.server.stats();
        let everything = [
            "alpha.bin",
            "beta.bin",
            "gamma.txt",
            "post.par2",
            "post.vol00+1.par2",
            "post.vol01+2.par2",
            "post.vol03+4.par2",
            "post.vol07+8.par2",
        ];
        for name in everything {
            for id in ids_of_named(&source, name) {
                let asked_again_on_purpose = if missing.contains(&id) { 2 } else { 1 };
                assert!(
                    stats.body_count(&id) <= asked_again_on_purpose,
                    "attempt {attempt}: {id} fetched {} times",
                    stats.body_count(&id)
                );
            }
        }
    }
    println!("repair: {landed} of 16 kills landed before the job finished");
}

/// The binary built with crash points aborts as `point` is reached, and the same command again
/// must finish with the right bytes and fetch no article twice, other than the `missing` ones,
/// which every run asks for once more.
#[cfg(feature = "crash-points")]
async fn crash_then_rerun(case: &str, point: &str, missing: &[(&str, u32)], flags: &[&str]) -> Run {
    use std::os::unix::process::ExitStatusExt;
    let source = fixture_source(case, PART);
    let missing: HashSet<String> = missing
        .iter()
        .map(|&(name, part)| id_of(&source, name, part))
        .collect();
    let rig = Rig::start(
        source.clone(),
        Faults {
            missing: missing.clone(),
            ..Faults::default()
        },
        false,
    )
    .await;
    let config = rig.config(&rig.setup());
    let args = rig.download_args(&config, flags);
    let crashed = run_binary(
        args.clone(),
        vec![("FUSENET_CRASH_AT".into(), point.into())],
    )
    .await;
    let when = format!("{case}, crashed at {point}");
    assert_eq!(
        crashed.output.status.signal(),
        Some(6),
        "{when}: the run did not abort there: {}",
        crashed.stderr()
    );
    let left = what_the_dead_run_left(&rig);
    let rerun = run_binary(args, Vec::new()).await;
    check_rerun(&left, &rerun, &expected_outputs(case), &when);
    assert_eq!(
        tree_hashes(&rig.out_dir()),
        expected_outputs(case),
        "{when}"
    );
    let stats = rig.server.stats();
    for (id, count) in &stats.bodies {
        let allowed = if missing.contains(id) { 2 } else { 1 };
        assert!(*count <= allowed, "{when}: {id} fetched {count} times");
    }
    rerun
}

#[cfg(feature = "crash-points")]
#[tokio::test(flavor = "multi_thread")]
async fn dod7_a_crash_as_each_stage_begins_leaves_a_download_the_rerun_finishes_without_fetching() {
    for (case, point) in [
        ("dod3-obfuscated-rar", "verifying"),
        ("dod3-obfuscated-rar", "extracting"),
        ("dod4-stored-multivolume", "extracting"),
        ("dod5-password-headers", "extracting"),
    ] {
        let password = if case.starts_with("dod5") {
            fixture_password(case)
        } else {
            String::new()
        };
        let mut flags: Vec<&str> = Vec::new();
        if !password.is_empty() {
            flags.extend(["--password", &password]);
        }
        crash_then_rerun(case, point, &[], &flags).await;
    }
    let repaired = crash_then_rerun(
        "dod2-repair",
        "repairing",
        &[("alpha.bin", 3), ("beta.bin", 2)],
        &[],
    )
    .await;
    let done = repaired
        .events()
        .into_iter()
        .find(|event| event.event() == "completed")
        .unwrap();
    assert_eq!(
        done.get("repair").get("slices_rebuilt").uint(),
        4,
        "the rerun repairs the two slices each lost article touches"
    );
}

/// A publish refused because the user put something in the output directory while the job
/// downloaded leaves that directory the user's: the next run refuses it too and moves nothing
/// into it. Once the way is clear, the same command finishes the output without fetching any
/// article again. A publish that stops half way is the kill test's below.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn dod7_an_output_the_user_filled_stays_theirs_and_the_rerun_finishes_without_fetching() {
    let case = "dod2-repair";
    let source = fixture_source(case, PART);
    let missing: HashSet<String> = [
        id_of(&source, "alpha.bin", 3),
        id_of(&source, "beta.bin", 2),
    ]
    .into();
    let rig = Rig::start(
        source.clone(),
        Faults {
            missing: missing.clone(),
            slow_bytes_per_sec: Some(1_000_000),
            ..Faults::default()
        },
        false,
    )
    .await;
    let config = rig.config(&rig.setup());
    let args = rig.download_args(&config, &[]);
    let obstacle = rig.out_dir().join("gamma.txt");

    let refused = {
        let (args, obstacle) = (args.clone(), obstacle.clone());
        tokio::task::spawn_blocking(move || {
            follow(args, |_| {
                std::fs::create_dir_all(&obstacle).unwrap();
                Signal::Continue
            })
        })
        .await
        .unwrap()
    };
    assert_eq!(refused.code, Some(7), "the occupied output is not refused");
    assert_eq!(
        std::fs::read_dir(rig.out_dir()).unwrap().count(),
        1,
        "something moved into an output the job did not own"
    );

    let again = run_binary(args.clone(), Vec::new()).await;
    assert_eq!(again.code(), 2, "{}", again.stdout());
    assert!(
        again.stdout().contains("\"error\":\"output_exists\""),
        "{}",
        again.stdout()
    );
    assert_eq!(
        std::fs::read_dir(rig.out_dir()).unwrap().count(),
        1,
        "the rerun moved into an output the user had filled"
    );

    std::fs::remove_dir(&obstacle).unwrap();
    let rerun = run_binary(args, Vec::new()).await;
    assert_eq!(rerun.code(), 0, "{}", rerun.stdout());
    assert_eq!(tree_hashes(&rig.out_dir()), expected_outputs(case));
    let stats = rig.server.stats();
    for name in ["alpha.bin", "beta.bin", "gamma.txt", "post.par2"] {
        for id in ids_of_named(&source, name) {
            if !missing.contains(&id) {
                assert_eq!(stats.body_count(&id), 1, "{id} of {name} was fetched again");
            }
        }
    }
}

/// Starts the binary and kills it once its output directory holds `placed` entries, so the
/// kill falls while the results move. Returns the exit code, `None` if the signal ended the
/// process. Blocks.
fn kill_when_the_output_holds(
    args: &[String],
    output: &std::path::Path,
    placed: usize,
) -> Option<i32> {
    let mut child = Command::new(fusenet_binary())
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    while std::fs::read_dir(output).map_or(0, Iterator::count) < placed {
        if let Some(status) = child.try_wait().unwrap() {
            return status.code();
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the output never filled"
        );
        std::thread::sleep(Duration::from_micros(50));
    }
    let _ = child.kill();
    child.wait().unwrap().code()
}

/// A post of 200 small results, the rig that serves it, and the hashes the output must have.
async fn two_hundred_results() -> (Rig, BTreeMap<String, String>) {
    let names: Vec<String> = (0..200).map(|n| format!("photo{n:03}.jpg")).collect();
    let files: Vec<(&str, usize)> = names.iter().map(|name| (name.as_str(), 3_000)).collect();
    let rig = Rig::plain(files_source(&files, 100_000)).await;
    let expected = names
        .iter()
        .enumerate()
        .map(|(file, name)| (name.clone(), hex(&rig.expected(file))))
        .collect();
    (rig, expected)
}

/// What a run that died while it moved the results left, checked through the same command
/// again: it finishes with the right bytes, leaves no temporary file in the output and fetches
/// no article twice. Gives what was left, and whether the rerun found the job finished.
async fn rerun_after_a_dead_publish(
    rig: &Rig,
    args: Vec<String>,
    expected: &BTreeMap<String, String>,
    when: &str,
) -> (Left, bool) {
    let left = what_the_dead_run_left(rig);
    let rerun = run_binary(args, Vec::new()).await;
    let earlier = check_rerun(&left, &rerun, expected, when);
    assert_eq!(&tree_hashes(&rig.out_dir()), expected, "{when}");
    assert_eq!(
        std::fs::read_dir(rig.out_dir())
            .unwrap()
            .filter_map(Result::ok)
            .filter(|entry| entry
                .file_name()
                .to_string_lossy()
                .contains("fusenet-partial"))
            .count(),
        0,
        "{when}: no temporary file is left in the output"
    );
    let twice: Vec<_> = rig
        .server
        .stats()
        .bodies
        .into_iter()
        .filter(|(_, count)| *count > 1)
        .collect();
    assert!(twice.is_empty(), "{when}: fetched twice: {twice:?}");
    (left, earlier)
}

/// Kills the binary after a random number of a post's 200 results are in the output. However
/// many were placed, the rerun finishes with the right bytes and fetches no article twice.
///
/// Publishing 200 files takes a few milliseconds, so how many kills fall while the results move,
/// and not after, depends on the machine. The crash-points build lands every one
/// (`dod7_a_crash_after_any_number_of_results_moved_*`).
#[tokio::test(flavor = "multi_thread")]
async fn dod7_a_kill_while_the_results_move_leaves_nothing_the_same_command_cannot_finish() {
    let mut random = Seeded(20_261_204);
    let (mut landed, mut partial, mut finished_earlier) = (0, 0, 0);
    for attempt in 0..20 {
        let (rig, expected) = two_hundred_results().await;
        let config = rig.config(&rig.setup());
        let args = rig.download_args(&config, &[]);
        let placed = random.between(1, 100) as usize;
        let first = {
            let args = args.clone();
            let output = rig.out_dir();
            tokio::task::spawn_blocking(move || kill_when_the_output_holds(&args, &output, placed))
                .await
                .unwrap()
        };
        if first.is_some() {
            assert_eq!(first, Some(0), "attempt {attempt}");
            assert_eq!(tree_hashes(&rig.out_dir()), expected);
            continue;
        }
        landed += 1;
        let when = format!("attempt {attempt}, killed once {placed} results were in the output");
        let (left, earlier) = rerun_after_a_dead_publish(&rig, args, &expected, &when).await;
        partial += usize::from(left.output.as_ref() != Some(&expected));
        finished_earlier += usize::from(earlier);
    }
    println!(
        "publish: {landed} of 20 kills landed; {partial} left a target that was not whole, {finished_earlier} reruns found the job finished"
    );
}

#[cfg(feature = "crash-points")]
#[tokio::test(flavor = "multi_thread")]
async fn dod7_a_crash_after_any_number_of_results_moved_leaves_nothing_the_same_command_cannot_finish()
 {
    use std::os::unix::process::ExitStatusExt;
    let mut random = Seeded(20_261_205);
    for attempt in 0..20 {
        let (rig, expected) = two_hundred_results().await;
        let config = rig.config(&rig.setup());
        let args = rig.download_args(&config, &[]);
        let placed = random.between(1, 200);
        let point = format!("mid_publish#{placed}");
        let crashed = run_binary(args.clone(), vec![("FUSENET_CRASH_AT".into(), point)]).await;
        let when = format!("attempt {attempt}, crashed after {placed} results were placed");
        assert_eq!(crashed.output.status.signal(), Some(6), "{when}");
        let (left, earlier) = rerun_after_a_dead_publish(&rig, args, &expected, &when).await;
        let output = left.output.unwrap_or_default();
        assert_eq!(output.len() as u64, placed, "{when}: {output:?}");
        assert!(
            !earlier,
            "{when}: a job with results still to move was taken for finished"
        );
    }
}

/// A run that put every result in place and died while it deleted its work directory, which
/// a directory it cannot delete stands in for here, has finished the job. The same command
/// then exits 0, says so, fetches nothing and clears what the dead run left.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn dod7_a_run_that_died_while_deleting_its_work_directory_is_finished_by_the_rerun() {
    use std::os::unix::fs::PermissionsExt;
    let case = "dod4-stored-multivolume";
    let rig = Rig::plain(fixture_source(case, PART)).await;
    let config = rig.config(&rig.setup());
    let args = rig.download_args(&config, &[]);
    let nzb = std::fs::read(rig.scratch.nzb()).unwrap();
    let id = fusenet::JobId::from_nzb_bytes(&nzb).to_string();
    let stuck = rig.scratch.work().join(&id).join("stuck");
    std::fs::create_dir_all(&stuck).unwrap();
    std::fs::write(stuck.join("pinned"), b"x").unwrap();
    std::fs::set_permissions(&stuck, std::fs::Permissions::from_mode(0o555)).unwrap();

    let first = run_binary(args.clone(), Vec::new()).await;
    assert_eq!(first.code(), 0, "{}", first.stderr());
    let condemned = rig.scratch.work().join(format!("{id}.removing"));
    assert!(condemned.join("published").is_file());
    let stuck = condemned.join("stuck");
    std::fs::set_permissions(&stuck, std::fs::Permissions::from_mode(0o755)).unwrap();
    let fetched = rig.server.stats().total_bodies();

    let rerun = run_binary(args, Vec::new()).await;
    assert_eq!(rerun.code(), 0, "{}", rerun.stderr());
    let left = Left {
        output: Some(expected_outputs(case)),
        job: true,
    };
    assert!(check_rerun(&left, &rerun, &expected_outputs(case), "rerun"));
    let first_files = names(first.last_event().get("files"));
    assert_eq!(names(rerun.last_event().get("files")), first_files);
    assert_eq!(transitions(&rerun.events()), ["queued>completed"]);
    assert_eq!(rig.server.stats().total_bodies(), fetched);
    assert_eq!(tree_hashes(&rig.out_dir()), expected_outputs(case));
    assert_eq!(std::fs::read_dir(rig.scratch.work()).unwrap().count(), 0);

    let again = run_binary(rig.download_args(&config, &[]), Vec::new()).await;
    assert_eq!(
        again.code(),
        2,
        "a finished job leaves nothing to recognise it by"
    );
    assert_eq!(again.last_event().get("error").str(), "output_exists");
}

#[tokio::test(flavor = "multi_thread")]
async fn dod8_a_backup_server_covers_what_the_primary_lacks_in_a_post_that_unpacks() {
    let case = "dod4-stored-multivolume";
    let source = fixture_source(case, PART);
    let lacking: HashSet<String> = [
        id_of(&source, "archive.part1.rar", 2),
        id_of(&source, "archive.part2.rar", 5),
        id_of(&source, "archive.part3.rar", 1),
        id_of(&source, "archive.part4.rar", 4),
    ]
    .into();
    let rig = Rig::start(
        source.clone(),
        Faults {
            missing: lacking.clone(),
            ..Faults::default()
        },
        false,
    )
    .await;
    let backup = another_server(&source, Faults::default()).await;
    let config = rig.config(&Setup {
        extra: server_table(backup.addr().port(), 1, 2),
        ..rig.setup()
    });
    let run = rig.download_with(&config, &["--json"], &[]).await;
    assert_eq!(run.code(), 0, "{}", run.stderr());
    assert_eq!(tree_hashes(&rig.out_dir()), expected_outputs(case));
    assert!(
        run.events()
            .iter()
            .all(|event| !matches!(event.event(), "segment_missing" | "repair_planned")),
        "the backup had every article, so nothing is missing and nothing needs repair"
    );
    let fallback = backup.stats();
    for id in &lacking {
        assert_eq!(fallback.body_count(id), 1, "the backup for {id}");
    }
    assert_eq!(fallback.total_bodies(), lacking.len() as u64);
    backup.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn dod8_a_recovery_volume_only_the_backup_has_is_fetched_from_it_when_repair_needs_it() {
    let case = "dod2-repair";
    let source = fixture_source(case, PART);
    let mut lacking: HashSet<String> = ids_of_named(&source, "post.vol03+4.par2")
        .into_iter()
        .collect();
    let damage = [
        id_of(&source, "alpha.bin", 3),
        id_of(&source, "beta.bin", 2),
    ];
    lacking.extend(damage.iter().cloned());
    let rig = Rig::start(
        source.clone(),
        Faults {
            missing: lacking,
            ..Faults::default()
        },
        false,
    )
    .await;
    let backup = another_server(
        &source,
        Faults {
            missing: damage.iter().cloned().collect(),
            ..Faults::default()
        },
    )
    .await;
    let config = rig.config(&Setup {
        extra: server_table(backup.addr().port(), 1, 2),
        ..rig.setup()
    });
    let run = rig.download_with(&config, &["--json"], &[]).await;
    assert_eq!(run.code(), 0, "{}", run.stderr());
    assert_eq!(tree_hashes(&rig.out_dir()), expected_outputs(case));
    let volume = ids_of_named(&source, "post.vol03+4.par2");
    let from_backup: u64 = volume.iter().map(|id| backup.stats().body_count(id)).sum();
    assert_eq!(from_backup, volume.len() as u64);
    backup.shutdown().await;
}
