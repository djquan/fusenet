//! A post that holds a 7z or zip archive: the archive reaches the output as it was posted, with
//! a warning, and the job exits 0. The real binary against the real test server.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use fusenet_testserver::ArticleSource;
use support::archives::{seven_zip, zip};
use support::json::Json;
use support::*;

const PART: usize = 10_000;

struct Packed {
    file: &'static str,
    format: &'static str,
    bytes: Vec<u8>,
}

fn packed(file: &'static str, encrypted: bool) -> Packed {
    let content = noise(5, 30_000);
    if file.ends_with(".7z") {
        Packed {
            file,
            format: "7z",
            bytes: seven_zip("inside/data.bin", &content, encrypted),
        }
    } else {
        Packed {
            file,
            format: "zip",
            bytes: zip("inside/data.bin", &content, encrypted),
        }
    }
}

fn post_with(archive: &Packed) -> ArticleSource {
    ArticleSource::Files {
        files: vec![
            (archive.file.to_owned(), archive.bytes.clone()),
            ("post.nfo".to_owned(), noise(8, 900)),
        ],
        part_size: PART,
    }
}

fn warnings(events: &[Json]) -> Vec<&Json> {
    events
        .iter()
        .filter(|event| event.event() == "warning")
        .collect()
}

fn the_warning_text(archive: &Packed) -> String {
    format!(
        "{} is a {} archive; it stays packed by default. Use --unpack-archives to extract it",
        archive.file, archive.format
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn a_7z_or_zip_post_ends_with_the_archive_in_the_output_a_warning_event_and_exit_0() {
    for (file, encrypted) in [
        ("post.7z", false),
        ("post.zip", false),
        ("locked.7z", true),
        ("locked.zip", true),
    ] {
        let archive = packed(file, encrypted);
        let rig = Rig::plain(post_with(&archive)).await;
        let run = rig.download(&["--json"]).await;
        assert_eq!(run.code(), 0, "{file}: {}", run.stderr());
        assert_eq!(
            std::fs::read(rig.output(file)).unwrap(),
            archive.bytes,
            "{file}: the archive is in the output byte for byte"
        );
        assert_eq!(sha256_file(&rig.output("post.nfo")), rig.expected(1));

        let events = run.events();
        let warned = warnings(&events);
        assert_eq!(warned.len(), 1, "{file}: {events:?}");
        assert_eq!(warned[0].get("kind").str(), "archive_left_packed");
        assert_eq!(warned[0].get("message").str(), the_warning_text(&archive));

        let done = run.last_event();
        assert_eq!(done.event(), "completed", "{file}");
        assert_eq!(done.get("exit_code").uint(), 0);
        let left = done.get("left_packed").arr();
        assert_eq!(left.len(), 1, "{file}");
        assert_eq!(left[0].get("name").str(), file);
        assert_eq!(left[0].get("format").str(), archive.format);
        assert_eq!(done.get("extracted_files").uint(), 0);
        assert_eq!(
            done.get("files").arr().len(),
            2,
            "{file}: the archive counts among the files"
        );
        assert!(
            events.iter().all(|event| event.event() != "failed"),
            "{file}"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_text_output_says_so_in_one_warning_line_and_one_line_of_the_summary() {
    for file in ["post.7z", "post.zip"] {
        let archive = packed(file, false);
        let rig = Rig::plain(post_with(&archive)).await;
        let run = rig.download(&[]).await;
        assert_eq!(run.code(), 0, "{file}: {}", run.stderr());
        let wanted = format!("warning: {}", the_warning_text(&archive));
        let lines: Vec<&str> = run
            .stderr()
            .lines()
            .filter(|line| line.contains("warning"))
            .collect();
        assert_eq!(lines, [wanted.as_str()], "{file}");
        assert!(
            run.stdout().lines().any(|line| line
                == format!(
                    "Left {file} packed: use --unpack-archives to extract {} archives",
                    archive.format
                )),
            "{file}: {}",
            run.stdout()
        );
        assert!(run.stdout().starts_with("Downloaded 2 files"), "{file}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn no_unpack_hands_the_archive_over_without_a_warning() {
    for file in ["post.7z", "post.zip"] {
        let archive = packed(file, false);
        let rig = Rig::plain(post_with(&archive)).await;
        let run = rig.download(&["--json", "--no-unpack"]).await;
        assert_eq!(run.code(), 0, "{file}: {}", run.stderr());
        assert_eq!(std::fs::read(rig.output(file)).unwrap(), archive.bytes);
        let events = run.events();
        assert!(warnings(&events).is_empty(), "{file}: {events:?}");
        assert!(
            run.last_event().get("left_packed").arr().is_empty(),
            "{file}"
        );

        let text = Rig::plain(post_with(&archive)).await;
        let run = text.download(&["--no-unpack"]).await;
        assert_eq!(run.code(), 0, "{file}: {}", run.stderr());
        assert!(!run.stderr().contains("warning"), "{file}");
        assert!(!run.stdout().contains("packed"), "{file}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_post_with_a_rar_set_and_a_zip_unpacks_the_rar_and_passes_the_zip_through() {
    let case = "dod4-stored-multivolume";
    let archive = packed("extras.zip", false);
    let mut files = fixture_files(case);
    files.insert(0, (archive.file.to_owned(), archive.bytes.clone()));
    let rig = Rig::plain(ArticleSource::Files {
        files,
        part_size: PART,
    })
    .await;
    let run = rig.download(&["--json"]).await;
    assert_eq!(run.code(), 0, "{}", run.stderr());

    let mut wanted = expected_outputs(case);
    wanted.insert("extras.zip".to_owned(), sha256_hex(&archive.bytes));
    assert_eq!(tree_hashes(&rig.out_dir()), wanted);

    let events = run.events();
    let warned = warnings(&events);
    assert_eq!(warned.len(), 1, "{events:?}");
    assert_eq!(warned[0].get("kind").str(), "archive_left_packed");
    assert_eq!(warned[0].get("message").str(), the_warning_text(&archive));
    let done = run.last_event();
    assert_eq!(done.get("exit_code").uint(), 0);
    assert_eq!(done.get("extracted_files").uint(), 3);
    let left = done.get("left_packed").arr();
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].get("name").str(), "extras.zip");
    assert_eq!(left[0].get("format").str(), "zip");
}

async fn with_rules(rig: &Rig, rules: &str, args: &[&str]) -> Run {
    let config = rig.config(&Setup {
        extra: format!("\n[downloads]\n{rules}\n"),
        ..rig.setup()
    });
    rig.download_with(&config, args, &[]).await
}

#[tokio::test(flavor = "multi_thread")]
async fn cleanup_skips_samples_and_listed_suffixes_only_after_unpacking() {
    let mut files = fixture_files("dod4-stored-multivolume");
    for name in [
        "Show-SAMPLE.MKV",
        "Resampled.mkv",
        "sample.txt",
        "Notes.NFO",
    ] {
        files.push((name.to_owned(), name.as_bytes().to_vec()));
    }
    let rig = Rig::plain(ArticleSource::Files {
        files,
        part_size: PART,
    })
    .await;
    let rules = "ignore_samples = true\ncleanup_list = ['.nfo', 'BIN']";
    let run = with_rules(&rig, rules, &["--json"]).await;
    assert_eq!(run.code(), 0, "{}", run.stdout());
    let tree = tree_hashes(&rig.out_dir());
    assert_eq!(
        tree.keys().map(String::as_str).collect::<Vec<_>>(),
        ["Resampled.mkv", "readme.txt", "sample.txt"]
    );
    let done = run.last_event();
    let removed = done.get("removed").arr();
    for name in ["Show-SAMPLE.MKV", "Notes.NFO", "movie.bin", "sub/extra.bin"] {
        assert!(
            removed.iter().any(|item| item.get("name").str() == name),
            "{done:?}"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn cleanup_refuses_unwanted_files_and_empty_results_without_discarding_the_download() {
    for rules in [
        "unwanted_extensions = ['Bin']",
        "cleanup_list = ['bin', 'txt']",
    ] {
        let rig = Rig::plain(fixture_source("dod4-stored-multivolume", PART)).await;
        let failed = with_rules(&rig, rules, &["--json"]).await;
        assert_eq!(failed.code(), 4, "{}", failed.stdout());
        assert!(!rig.out_dir().exists());
        assert!(the_work_dir(&rig.scratch).is_some());
        let retry = rig.download(&["--json"]).await;
        assert_eq!(retry.code(), 0, "{}", retry.stdout());
        assert!(retry.last_event().get("resumed_segments").uint() > 0);
        assert_eq!(
            tree_hashes(&rig.out_dir()),
            expected_outputs("dod4-stored-multivolume")
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn cleanup_rejects_patterns_and_does_not_apply_to_a_raw_download() {
    let rig = Rig::plain(post_with(&packed("extras.zip", false))).await;
    let bad = with_rules(&rig, "cleanup_list = ['*.zip']", &[]).await;
    assert_eq!(bad.code(), 2);
    assert!(bad.stderr().contains("cleanup_list"), "{}", bad.stderr());
    let raw = with_rules(
        &rig,
        "cleanup_list = ['nfo']\nunwanted_extensions = ['zip']",
        &["--download-only"],
    )
    .await;
    assert_eq!(raw.code(), 0, "{}", raw.stderr());
    assert_eq!(sha256_file(&rig.output("extras.zip")), rig.expected(0));
    assert_eq!(sha256_file(&rig.output("post.nfo")), rig.expected(1));
}

fn archive_tools() -> bool {
    let present = ["/usr/bin/prlimit", "/usr/bin/7z"]
        .iter()
        .all(|file| std::path::Path::new(file).is_file());
    if !present {
        eprintln!("SKIP: extended unpacking needs 7z and prlimit");
    }
    present
}

async fn archive_job(name: &str, bytes: Vec<u8>) -> Rig {
    Rig::plain(ArticleSource::Files {
        files: vec![(name.into(), bytes)],
        part_size: PART,
    })
    .await
}

#[tokio::test(flavor = "multi_thread")]
async fn extended_unpack_handles_encrypted_nested_archives_and_retries_without_fetching_again() {
    if !archive_tools() {
        return;
    }
    let rig = Rig::plain(fixture_source("archives", PART)).await;
    for args in [vec!["--json"], vec!["--json", "--password", "wrong"]] {
        let failed = with_rules(&rig, "unpack_archives = true", &args).await;
        assert_eq!(failed.code(), 5, "{}", failed.stdout());
        assert!(!rig.out_dir().exists());
        assert!(!failed.stdout().contains("secret"));
    }
    let run = rig
        .download(&["--json", "--unpack-archives", "--password", "secret"])
        .await;
    assert_eq!(run.code(), 0, "{}", run.stdout());
    assert_eq!(tree_hashes(&rig.out_dir()), expected_outputs("archives"));
    let done = run.last_event();
    assert_eq!(done.get("resumed_segments").uint(), 1);
    assert!(done.get("left_packed").arr().is_empty());
    assert_eq!(done.get("extracted_files").uint(), 4);
    assert!(!run.stdout().contains("secret"));
}

#[tokio::test(flavor = "multi_thread")]
async fn extended_unpack_checks_old_encrypted_rars_and_rars_inside_rars() {
    if !archive_tools() {
        return;
    }
    let codecs = std::process::Command::new("/usr/bin/7z")
        .arg("i")
        .output()
        .unwrap();
    if !String::from_utf8_lossy(&codecs.stdout)
        .split_whitespace()
        .any(|name| name == "Rar")
    {
        eprintln!("SKIP: this 7z package lacks the RAR codec");
        return;
    }
    for case in [
        "../rar/rar4-encrypted-data",
        "../rar/rar4-encrypted-headers",
    ] {
        let rig = Rig::plain(fixture_source(case, PART)).await;
        let run = rig
            .download(&["--json", "--unpack-archives", "--password", "secret"])
            .await;
        assert_eq!(run.code(), 0, "{case}: {}", run.stdout());
        assert_eq!(tree_hashes(&rig.out_dir()), expected_outputs(case));
    }
    let rig = Rig::plain(fixture_source("nested-archive", PART)).await;
    let run = rig
        .download(&["--json", "--unpack-archives", "--keep"])
        .await;
    assert_eq!(run.code(), 0, "{}", run.stdout());
    assert_eq!(sha256_file(&rig.output("outer.rar")), rig.expected(0));
    let tree = tree_hashes(&rig.out_dir());
    assert_eq!(
        tree["deep.txt"],
        "dc186751dd79f805037ef863959c3e9c64a214b58e0b5e8062b175ba8df542f7"
    );
    assert_eq!(
        tree["inner.rar"],
        expected_outputs("nested-archive")["inner.rar"]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn extended_unpack_keeps_collisions_and_rejects_unsafe_damaged_or_too_deep_archives() {
    if !archive_tools() {
        return;
    }
    let rig = Rig::plain(ArticleSource::Files {
        files: vec![
            ("one.zip".into(), zip("file.txt", b"one", false)),
            ("two.7z".into(), seven_zip("file.txt", b"two", false)),
            ("file.txt".into(), b"outside".to_vec()),
        ],
        part_size: PART,
    })
    .await;
    let run = rig.download(&["--json", "--unpack-archives"]).await;
    assert_eq!(run.code(), 0, "{}", run.stdout());
    let mut contents = ["file.txt", "file.1.txt", "file.2.txt"]
        .map(|name| std::fs::read_to_string(rig.output(name)).unwrap());
    contents.sort();
    assert_eq!(contents, ["one", "outside", "two"]);
    let mut deep = zip("plain", b"nested", false);
    for _ in 0..5 {
        deep = zip("inner.zip", &deep, false);
    }
    let mut damaged = zip("broken", b"bad crc", false);
    damaged[36] ^= 1;
    for bytes in [
        deep,
        damaged,
        zip("../escape", b"unsafe", false),
        zip("C:\\escape", b"unsafe", false),
        std::fs::read(fixture_dir("archive-link").join("link.zip")).unwrap(),
    ] {
        let rig = archive_job("test.zip", bytes).await;
        let run = rig.download(&["--unpack-archives", "--json"]).await;
        assert_eq!(run.code(), 4, "{}", run.stdout());
        assert!(!rig.out_dir().exists());
        assert!(the_work_dir(&rig.scratch).is_some());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn extended_unpack_applies_the_servers_cleanup_rules_to_the_nested_results() {
    if !archive_tools() {
        return;
    }
    let stack = support::stack::Stack::start(
        "nested-archives",
        support::stack::Make {
            fixture: Some("archives"),
            part_size: PART,
            downloads: "unpack_archives = true\ncleanup_list = ['srt']".into(),
            ..Default::default()
        },
    )
    .await;
    let id = stack
        .add_nzb("Nested", stack.nzb.as_bytes(), "&password=secret&pp=3")
        .await;
    stack.completed(&id).await;
    let tree = tree_hashes(&stack.folder("Nested"));
    assert_eq!(tree.len(), 1);
    assert_eq!(tree["movie.mkv"], expected_outputs("archives")["movie.mkv"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn sorting_keeps_real_extensions_and_numbers_collisions_inside_the_job_folder() {
    let rig = Rig::plain(ArticleSource::Files {
        files: vec![
            ("a.MKV".to_owned(), b"one".to_vec()),
            ("b.mkv".to_owned(), b"two".to_vec()),
            ("notes.nfo".to_owned(), b"notes".to_vec()),
        ],
        part_size: PART,
    })
    .await;
    let rules = "sort_format = '{category}/{extension}/{job}'\ncleanup_list = ['nfo']";
    let run = with_rules(&rig, rules, &["--json"]).await;
    assert_eq!(run.code(), 0, "{}", run.stderr());
    assert_eq!(tree_hashes(&rig.out_dir()).len(), 2);
    assert_eq!(
        sha256_file(&rig.output("default/mkv/post.MKV")),
        rig.expected(0)
    );
    assert_eq!(
        sha256_file(&rig.output("default/mkv/post.1.mkv")),
        rig.expected(1)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn sort_patterns_reject_escapes_and_do_not_interpret_fields_in_filenames() {
    let rig = archive_job("a{job}.zip", b"payload".to_vec()).await;
    for bad in [
        "../{stem}",
        "path//{index}",
        "/absolute",
        "C:/bad",
        "{unknown}",
        "{stem",
    ] {
        let failed = with_rules(&rig, &format!("sort_format = '{bad}'"), &[]).await;
        assert_eq!(failed.code(), 2, "{bad}: {}", failed.stderr());
        assert!(failed.stderr().contains("sort_format"));
    }
    let run = with_rules(&rig, "sort_format = '{index} - {stem}'", &["--json"]).await;
    assert_eq!(run.code(), 0, "{}", run.stderr());
    assert_eq!(sha256_file(&rig.output("01 - a{job}.zip")), rig.expected(0));
}
