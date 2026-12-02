//! Exit codes 6 and 7 as a user meets them: the real binary against the real test server.
//!
//! Exit 1 has no test here because nothing a user can do reaches it: it means the engine broke
//! one of its own invariants, which is a bug. `src/messages.rs` pins its message and hint.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use fusenet_testserver::ArticleSource;
use support::*;

/// A post that holds one RAR 5 archive with a symbolic link in it, which the unpacker refuses.
fn symlink_rar_post() -> ArticleSource {
    let archive = std::fs::read(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/rar/rar5-symlink/archive.rar"),
    )
    .unwrap();
    ArticleSource::Files {
        files: vec![
            ("post.rar".to_owned(), archive),
            ("post.nfo".to_owned(), noise(8, 900)),
        ],
        part_size: 100_000,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_rar_feature_the_unpacker_lacks_exits_6_and_no_unpack_hands_the_archive_over_whole() {
    let rig = Rig::plain(symlink_rar_post()).await;
    let run = rig.download(&["--json"]).await;
    assert_eq!(run.code(), 6, "{}", run.stderr());
    let failed = run.last_event();
    assert_eq!(failed.event(), "failed");
    assert_eq!(failed.get("error").str(), "unsupported_archive");
    assert_eq!(
        failed.get("message").str(),
        "unsupported archive: symbolic link"
    );
    assert_eq!(failed.get("exit_code").uint(), 6);
    assert!(
        failed.get("hint").str().contains("--no-unpack"),
        "{}",
        failed.get("hint").str()
    );
    assert!(!rig.scratch.out().join("post").exists());
    let fetched = rig.server.stats().total_bodies();

    let config = rig.config(&rig.setup());
    let text = rig.download_with(&config, &["--no-unpack"], &[]).await;
    assert_eq!(text.code(), 0, "{}", text.stderr());
    assert_eq!(sha256_file(&rig.output("post.rar")), rig.expected(0));
    assert_eq!(
        rig.server.stats().total_bodies(),
        fetched,
        "the rerun took the files from the work directory"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_rar_feature_the_unpacker_lacks_ends_stderr_with_one_line_and_a_hint() {
    let rig = Rig::plain(symlink_rar_post()).await;
    let config = rig.config(&rig.setup());
    let run = rig.download_with(&config, &[], &[]).await;
    assert_eq!(run.code(), 6);
    let lines: Vec<&str> = run.stderr().lines().collect();
    assert_eq!(
        lines[lines.len().saturating_sub(2)..],
        [
            "fusenet: unsupported archive: symbolic link",
            "  run the same command with --no-unpack to put the archive in the output, then unpack it with another tool",
        ]
    );
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_read_only_output_directory_exits_7_and_the_rerun_after_fixing_it_fetches_nothing() {
    use std::os::unix::fs::PermissionsExt;
    let rig = Rig::plain(files_source(
        &[("a.bin", 300_000), ("b.bin", 5_000)],
        100_000,
    ))
    .await;
    let out = rig.scratch.out();
    std::fs::create_dir_all(&out).unwrap();
    std::fs::set_permissions(&out, std::fs::Permissions::from_mode(0o555)).unwrap();
    let run = rig.download(&["--json"]).await;
    std::fs::set_permissions(&out, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(run.code(), 7, "{}", run.stderr());
    let failed = run.last_event();
    assert_eq!(failed.event(), "failed");
    assert_eq!(failed.get("error").str(), "io");
    assert_eq!(failed.get("exit_code").uint(), 7);
    let message = failed.get("message").str();
    assert!(
        message.contains(&out.join("post").display().to_string())
            && message.contains("ermission denied"),
        "{message}"
    );
    assert!(
        failed
            .get("hint")
            .str()
            .contains("run the same command again")
    );
    assert_eq!(std::fs::read_dir(&out).unwrap().count(), 0);
    let fetched = rig.server.stats().total_bodies();
    assert_eq!(fetched, 4);

    let again = rig.download(&["--json"]).await;
    assert_eq!(again.code(), 0, "{}", again.stderr());
    assert_eq!(sha256_file(&rig.output("a.bin")), rig.expected(0));
    assert_eq!(sha256_file(&rig.output("b.bin")), rig.expected(1));
    assert_eq!(rig.server.stats().total_bodies(), fetched);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_where_the_output_directory_should_be_exits_7_before_a_single_article_is_fetched() {
    let rig = Rig::plain(files_source(&[("a.bin", 200_000)], 100_000)).await;
    std::fs::write(rig.scratch.out(), b"a file").unwrap();
    let config = rig.config(&rig.setup());
    let run = rig.download_with(&config, &[], &[]).await;
    assert_eq!(run.code(), 7, "{}", run.stderr());
    let lines: Vec<&str> = run.stderr().lines().collect();
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert_eq!(
        lines[0],
        format!(
            "fusenet: cannot use {}: Not a directory (os error 20)",
            rig.scratch.out().join("post").display()
        )
    );
    assert!(lines[1].starts_with("  a file stands where"), "{lines:?}");
    assert_eq!(rig.server.stats().total_bodies(), 0);
    assert_eq!(std::fs::read(rig.scratch.out()).unwrap(), b"a file");

    let json = rig.download(&["--json"]).await;
    assert_eq!(json.code(), 7);
    assert_eq!(json.events().len(), 1);
    assert_eq!(json.last_event().get("error").str(), "io");
}

/// An exabyte for every segment: more than any disk has.
const ABSURD: u64 = 1_000_000_000_000_000_000;

fn listing_absurd_sizes(rig: &Rig) -> String {
    let nzb = std::fs::read_to_string(rig.scratch.nzb()).unwrap();
    let mut out = String::new();
    let mut rest = nzb.as_str();
    while let Some(at) = rest.find("bytes=\"") {
        let (head, tail) = rest.split_at(at + "bytes=\"".len());
        out.push_str(head);
        out.push_str(&ABSURD.to_string());
        rest = &tail[tail.find('"').unwrap()..];
    }
    out.push_str(rest);
    out
}

#[tokio::test(flavor = "multi_thread")]
async fn a_post_larger_than_the_disk_exits_7_before_a_connection_and_leaves_nothing() {
    let rig = Rig::plain(files_source(
        &[("a.bin", 300_000), ("b.bin", 5_000)],
        100_000,
    ))
    .await;
    std::fs::write(rig.scratch.nzb(), listing_absurd_sizes(&rig)).unwrap();
    let config = rig.config(&rig.setup());

    let text = rig.download_with(&config, &[], &[]).await;
    assert_eq!(text.code(), 7, "{}", text.stderr());
    let lines: Vec<&str> = text.stderr().lines().collect();
    assert_eq!(lines.len(), 2, "{lines:?}");
    let work = rig.scratch.work();
    assert!(
        lines[0].starts_with(&format!(
            "fusenet: not enough free space on the disk that holds {}: the job needs ",
            work.display()
        )) && lines[0].contains("TiB and ")
            && lines[0].ends_with(" is free"),
        "{lines:?}"
    );
    assert_eq!(
        lines[1],
        "  free some space, put work_dir in the config file on a bigger disk, or pass another --output"
    );
    assert!(text.stdout().is_empty(), "{}", text.stdout());

    let json = rig.download_with(&config, &["--json"], &[]).await;
    assert_eq!(json.code(), 7);
    assert_eq!(
        json.events().len(),
        1,
        "no job event: the submit was refused"
    );
    let failed = json.last_event();
    assert_eq!(failed.event(), "failed");
    assert_eq!(failed.get("error").str(), "disk_full");
    assert_eq!(failed.get("exit_code").uint(), 7);
    assert_eq!(
        failed.get("message").str(),
        lines[0].trim_start_matches("fusenet: ")
    );
    assert!(failed.get("hint").str().contains("--output"));

    let stats = rig.server.stats();
    assert_eq!(stats.connections_opened, 0);
    assert_eq!(stats.total_bodies(), 0);
    assert!(!rig.scratch.out().exists());
    assert_eq!(std::fs::read_dir(&work).unwrap().count(), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn download_only_and_no_unpack_are_refused_for_the_same_reason() {
    let rig = Rig::plain(files_source(&[("a.bin", 200_000)], 100_000)).await;
    std::fs::write(rig.scratch.nzb(), listing_absurd_sizes(&rig)).unwrap();
    let config = rig.config(&rig.setup());
    for flag in ["--download-only", "--no-unpack"] {
        let run = rig.download_with(&config, &[flag, "--json"], &[]).await;
        assert_eq!(run.code(), 7, "{flag}: {}", run.stderr());
        assert_eq!(run.last_event().get("error").str(), "disk_full", "{flag}");
    }
    assert_eq!(rig.server.stats().connections_opened, 0);
}
