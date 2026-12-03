//! Runs the real `fusenet` binary against the NZB fixtures.

#![allow(clippy::unwrap_used)]

use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn fixture(case: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/nzb")
        .join(case);
    fs::read_dir(dir).unwrap().next().unwrap().unwrap().path()
}

fn fusenet<S: AsRef<OsStr>>(args: &[S]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_fusenet"))
        .args(args)
        .output()
        .unwrap()
}

fn inspect(path: &Path) -> Output {
    fusenet(&[OsStr::new("inspect"), path.as_os_str()])
}

fn stdout(output: &Output) -> &str {
    std::str::from_utf8(&output.stdout).unwrap()
}

fn stderr(output: &Output) -> &str {
    std::str::from_utf8(&output.stderr).unwrap()
}

fn scratch_dir(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("inspect")
        .join(name);
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn inspect_prints_the_summary_of_a_realistic_post() {
    let output = inspect(&fixture("realistic-multi-file"));
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(stderr(&output), "");
    assert_eq!(
        stdout(&output),
        "\
title: Some Release 2024
category: Movies > HD
passwords: 1
tags: none
groups: alt.binaries.example, alt.binaries.example.hd

files:
  #  kind                    segments    bytes  gaps  name
  1  par2-index                     1    53210     0  Some.Release.2024.1080p.par2
  2  par2-volume (1 block)          2   851222     0  Some.Release.2024.1080p.vol000+01.par2
  3  par2-volume (2 blocks)         3  1713703     0  Some.Release.2024.1080p.vol001+02.par2
  4  par2-volume (4 blocks)         5  3379204     0  Some.Release.2024.1080p.vol003+04.par2
  5  payload                        6  4282000     0  Some.Release.2024.1080p.part01.rar
  6  payload                        6  4282000     0  Some.Release.2024.1080p.part02.rar
  7  payload                        6  4282000     0  Some.Release.2024.1080p.part03.rar
  8  payload                        2  1057011     0  Some.Release.2024.1080p.part04.rar

totals:
  files: 8
  segments: 31
  bytes: 19900350 (19.0 MiB)
  par2 recovery blocks: 7
  unlisted segments: 0

warnings: none
"
    );
}

/// Inspects an NZB of one single-article file per `(name, bytes)`.
fn inspect_files(dir: &str, files: &[(&str, u64)]) -> String {
    let mut xml = String::from("<nzb>");
    for (name, bytes) in files {
        xml.push_str(&format!(
            "<file poster=\"p\" date=\"1\" subject=\"&quot;{name}&quot; yEnc (1/1)\"><groups><group>g</group></groups><segments><segment bytes=\"{bytes}\" number=\"1\">{name}@x</segment></segments></file>"
        ));
    }
    xml.push_str("</nzb>");
    let path = scratch_dir(dir).join("post.nzb");
    fs::write(&path, xml).unwrap();
    let output = inspect(&path);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    stdout(&output).to_owned()
}

#[test]
fn inspect_says_a_par2_volume_whose_name_gives_no_count_is_a_volume_of_unknown_blocks() {
    let text = inspect_files(
        "uncounted",
        &[
            ("post.vol-01.par2", 9_000),
            ("post.vol-02.par2", 17_000),
            ("post.vol-03.par2", 33_000),
            ("post.vol003+04.par2", 33_000),
            ("post.part1.rar", 50_000),
        ],
    );
    assert!(
        text.contains(
            "  1  par2-volume (blocks unknown)         1   9000     0  post.vol-01.par2\n"
        ),
        "{text}"
    );
    assert!(
        text.contains(
            "  par2 recovery blocks: 4, plus 3 volumes whose names do not say how many blocks\n"
        ),
        "{text}"
    );

    let text = inspect_files(
        "uncounted-only",
        &[("post.vol-01.par2", 9_000), ("post.part1.rar", 50_000)],
    );
    assert!(
        text.contains(
            "  par2 recovery blocks: unknown, in 1 volume whose name does not say how many blocks\n"
        ),
        "no name counts a block, so no count is given: {text}"
    );
}

#[test]
fn inspect_reports_gaps_and_warnings() {
    let output = inspect(&fixture("file-without-segments"));
    assert_eq!(output.status.code(), Some(0));
    let text = stdout(&output);
    assert!(
        text.ends_with(
            "warnings: 3
  <file> 1: no valid segments, file dropped
  <file> 2: no valid segments, file dropped
  <file> 4: duplicate segment 1, dropped
"
        ),
        "{text}"
    );

    let output = inspect(&fixture("gaps"));
    let text = stdout(&output);
    assert!(text.contains("  unlisted segments: 7\n"), "{text}");
    assert!(
        text.contains("  1  payload         4     40     2  hole.bin\n"),
        "{text}"
    );
}

#[test]
fn inspect_keeps_a_segment_whose_size_is_broken_and_says_it_estimated_it() {
    let output = inspect(&fixture("bad-number-and-bytes"));
    assert_eq!(output.status.code(), Some(0));
    let text = stdout(&output);
    assert!(
        text.contains("  1  payload         6     60     6  bad.bin\n"),
        "{text}"
    );
    assert!(text.contains("  unlisted segments: 6\n"), "{text}");
    assert!(
        text.ends_with(
            "\
warnings: 9
  <file> 1: segment dropped, invalid number
  <file> 1: segment dropped, invalid number
  <file> 1: segment dropped, invalid number
  <file> 1: segment dropped, invalid number
  <file> 1: segment dropped, invalid number
  <file> 1: segment dropped, invalid number
  <file> 1: segment 7 kept with an estimated size, invalid bytes
  <file> 1: segment 8 kept with an estimated size, invalid bytes
  <file> 1: segment 9 kept with an estimated size, invalid bytes
"
        ),
        "{text}"
    );
}

#[test]
fn inspect_counts_every_password_and_never_prints_one() {
    let output = inspect(&fixture("meta-entries"));
    assert_eq!(output.status.code(), Some(0));
    assert!(stdout(&output).contains("\npasswords: 3\n"));
    for secret in ["pw-one", "pw two"] {
        assert!(!stdout(&output).contains(secret));
        assert!(!stderr(&output).contains(secret));
    }

    let output = inspect(&fixture("realistic-multi-file"));
    assert!(!stdout(&output).contains("realistic-meta-pw"));
    assert!(!stderr(&output).contains("realistic-meta-pw"));

    let output = inspect(&fixture("filename-password"));
    assert_eq!(output.status.code(), Some(0));
    assert!(stdout(&output).contains("\npasswords: 1\n"));
    assert!(!stdout(&output).contains("s3cret"));
    assert!(!stderr(&output).contains("s3cret"));
}

#[test]
fn errors_name_the_file_but_mask_a_password_in_its_name() {
    let dir = scratch_dir("masked");
    let bad = dir.join("Broken{{s3cret}}.nzb");
    fs::copy(fixture("gzip-magic"), &bad).unwrap();

    let output = inspect(&bad);
    assert_eq!(output.status.code(), Some(2));
    assert_eq!(stdout(&output), "");
    assert_eq!(
        stderr(&output),
        format!(
            "fusenet: cannot parse {}/Broken{{{{...}}}}.nzb: input is gzip-compressed; decompress it first\n",
            dir.display()
        )
    );

    let missing = dir.join("Missing{{s3cret}}.nzb");
    let output = inspect(&missing);
    assert_eq!(output.status.code(), Some(2));
    assert_eq!(stdout(&output), "");
    assert!(!stderr(&output).contains("s3cret"), "{}", stderr(&output));
    assert!(
        stderr(&output).starts_with(&format!(
            "fusenet: cannot read {}/Missing{{{{...}}}}.nzb: ",
            dir.display()
        )),
        "{}",
        stderr(&output)
    );
}

#[test]
fn gzip_input_exits_2_with_a_one_line_error() {
    let path = fixture("gzip-magic");
    let output = inspect(&path);
    assert_eq!(output.status.code(), Some(2));
    assert_eq!(stdout(&output), "");
    assert_eq!(
        stderr(&output),
        format!(
            "fusenet: cannot parse {}: input is gzip-compressed; decompress it first\n",
            path.display()
        )
    );
}

#[test]
fn non_xml_input_exits_2_naming_the_parse_error() {
    let path = fixture("not-xml");
    let output = inspect(&path);
    assert_eq!(output.status.code(), Some(2));
    assert_eq!(stdout(&output), "");
    assert_eq!(
        stderr(&output),
        format!(
            "fusenet: cannot parse {}: invalid XML at byte 36: text outside the root element\n",
            path.display()
        )
    );
}

#[test]
fn other_parse_errors_exit_2() {
    for (case, message) in [
        ("root-not-nzb", "root element is not <nzb>"),
        ("no-valid-segments", "no downloadable files in NZB"),
        ("empty-file", "invalid XML at byte 0: no root element"),
    ] {
        let path = fixture(case);
        let output = inspect(&path);
        assert_eq!(output.status.code(), Some(2), "{case}");
        assert_eq!(stdout(&output), "", "{case}");
        assert_eq!(
            stderr(&output),
            format!("fusenet: cannot parse {}: {message}\n", path.display()),
            "{case}"
        );
    }
}

#[test]
fn missing_file_exits_2_with_a_one_line_error() {
    let path = scratch_dir("missing").join("does-not-exist.nzb");
    let output = inspect(&path);
    assert_eq!(output.status.code(), Some(2));
    assert_eq!(stdout(&output), "");
    let message = stderr(&output);
    assert!(
        message.starts_with(&format!("fusenet: cannot read {}: ", path.display())),
        "{message}"
    );
    assert_eq!(message.lines().count(), 1, "{message}");
}

#[test]
fn directory_instead_of_file_exits_2() {
    let output = inspect(&scratch_dir("a-directory"));
    assert_eq!(output.status.code(), Some(2));
    assert_eq!(stdout(&output), "");
    assert!(stderr(&output).starts_with("fusenet: cannot read "));
}

#[test]
fn usage_errors_exit_2() {
    for args in [&[][..], &["inspect"][..], &["bogus"][..]] {
        let output = fusenet(args);
        assert_eq!(output.status.code(), Some(2));
        assert_eq!(stdout(&output), "");
        assert!(stderr(&output).contains("Usage:"), "{}", stderr(&output));
    }
}

#[test]
fn control_characters_from_the_nzb_never_reach_the_terminal() {
    let dir = scratch_dir("control");
    let path = dir.join("escape.nzb");
    fs::write(
        &path,
        r#"<nzb><head><meta type="title">T&#27;[2Jitle</meta></head>
<file poster="p" date="1" subject="&quot;a&#27;[31m.rar&quot; yEnc (1/1)">
<groups><group>g&#10;h</group></groups>
<segments><segment bytes="5" number="1">id@x</segment></segments></file></nzb>"#,
    )
    .unwrap();

    let output = inspect(&path);
    assert_eq!(output.status.code(), Some(0));
    let text = stdout(&output);
    assert!(!text.contains('\u{1b}'), "{text:?}");
    assert!(text.contains("title: T\u{fffd}[2Jitle\n"), "{text:?}");
    assert!(text.contains("groups: g\u{fffd}h\n"), "{text:?}");
    assert!(text.contains("a\u{fffd}[31m.rar\n"), "{text:?}");
}
