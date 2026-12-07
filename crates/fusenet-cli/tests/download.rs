//! `fusenet download` as a user runs it: the real binary against the real test server.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use fusenet_testserver::{ArticleSource, Faults};
use support::json::Json;
use support::*;

fn post_with_par2() -> ArticleSource {
    files_source(
        &[
            ("movie.part1.rar", 900_000),
            ("movie.part2.rar", 350_000),
            ("movie.par2", 6_000),
            ("movie.vol000+02.par2", 120_000),
            ("movie.nfo", 900),
        ],
        100_000,
    )
}

fn names_in(events: &[Json]) -> Vec<String> {
    events
        .iter()
        .find(|event| event.event() == "completed")
        .unwrap()
        .get("files")
        .arr()
        .iter()
        .map(|file| file.get("name").str().to_owned())
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_clean_multi_file_post_downloads_byte_identical_over_tcp_and_tls() {
    for tls in [false, true] {
        let rig = Rig::start(post_with_par2(), Faults::default(), tls).await;
        let run = rig.download(&["--json", "--download-only"]).await;
        assert_eq!(run.code(), 0, "tls {tls}: {}", run.stderr());
        assert_eq!(run.stderr(), "");
        for (file, name) in
            (0..rig.source.file_count()).map(|f| (f, rig.source.file_name(f).unwrap().to_owned()))
        {
            assert_eq!(
                sha256_file(&rig.output(&name)),
                rig.expected(file),
                "tls {tls} {name}"
            );
        }
        let events = run.events();
        assert_eq!(events[0].event(), "job");
        assert_eq!(events[0].get("name").str(), "post");
        let states: Vec<_> = events
            .iter()
            .filter(|e| e.event() == "state")
            .map(|e| (e.get("from").str().to_owned(), e.get("to").str().to_owned()))
            .collect();
        assert_eq!(
            states,
            [
                ("queued".to_owned(), "downloading".to_owned()),
                ("downloading".to_owned(), "completed".to_owned())
            ]
        );
        let last = events.last().unwrap();
        assert_eq!(last.event(), "completed");
        assert_eq!(last.get("exit_code").uint(), 0);
        assert_eq!(last.get("missing").arr().len(), 0);
        assert_eq!(names_in(&events).len(), 5);
        assert!(events.iter().all(|e| e.event() != "warning"));
        assert_eq!(rig.server.stats().peak_connections, 4);
        assert_eq!(rig.server.stats().auth_successes, 4);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn without_json_the_summary_goes_to_stdout_and_noise_called_par2_is_a_warning() {
    let rig = Rig::plain(post_with_par2()).await;
    let run = rig.download(&[]).await;
    assert_eq!(run.code(), 0, "{}", run.stderr());
    assert!(
        run.stdout().starts_with("Downloaded 3 files ("),
        "{}",
        run.stdout()
    );
    assert!(
        run.stdout()
            .contains(&rig.scratch.out().join("post").display().to_string())
    );
    assert!(
        !run.stdout().contains("Left 1 PAR2 recovery volume"),
        "the volume was fetched in case it describes the set the index does not: {}",
        run.stdout()
    );
    assert!(
        run.stderr().ends_with(
            "fetching PAR2 recovery volumes\ndownloaded; verifying\n\
             warning: the PAR2 files hold no usable recovery set, so the files could not be verified\n"
        ),
        "{}",
        run.stderr()
    );
    assert!(!rig.output("movie.vol000+02.par2").exists());
    assert!(
        !rig.output("movie.par2").exists(),
        "a file called .par2 is an intermediate"
    );
    assert_eq!(sha256_file(&rig.output("movie.part1.rar")), rig.expected(0));
}

#[tokio::test(flavor = "multi_thread")]
async fn download_only_says_nothing_to_stderr_and_fetches_the_volumes() {
    let rig = Rig::plain(post_with_par2()).await;
    let run = rig.download(&["--download-only"]).await;
    assert_eq!(run.code(), 0);
    assert_eq!(run.stderr(), "");
    assert!(rig.output("movie.vol000+02.par2").is_file());
}

#[tokio::test(flavor = "multi_thread")]
async fn the_nzb_file_name_names_the_job_and_a_password_in_it_is_not_part_of_the_name() {
    let rig = Rig::plain(files_source(&[("a.bin", 120_000)], 100_000)).await;
    let renamed = rig.scratch.root.join("Some Release{{secret}}.nzb");
    std::fs::rename(rig.scratch.nzb(), &renamed).unwrap();
    let config = rig.config(&rig.setup());
    let run = run_binary(
        vec![
            "download".into(),
            renamed.display().to_string(),
            "-o".into(),
            rig.scratch.out().display().to_string(),
            "--config".into(),
            config.display().to_string(),
            "--download-only".into(),
            "--json".into(),
        ],
        vec![],
    )
    .await;
    assert_eq!(run.code(), 0, "{}", run.stderr());
    assert_eq!(run.events()[0].get("name").str(), "Some Release");
    assert!(rig.scratch.out().join("Some Release/a.bin").is_file());
}

#[tokio::test(flavor = "multi_thread")]
async fn an_output_directory_that_exists_is_refused_with_exit_2_before_anything_is_fetched() {
    let rig = Rig::plain(files_source(&[("a.bin", 120_000)], 100_000)).await;
    let target = rig.scratch.out().join("post");
    std::fs::create_dir_all(&target).unwrap();
    std::fs::write(target.join("mine"), b"keep").unwrap();
    let run = rig.download(&["--json", "--download-only"]).await;
    assert_eq!(run.code(), 2);
    let failure = run.last_event();
    assert_eq!(failure.event(), "failed");
    assert_eq!(failure.get("error").str(), "output_exists");
    assert_eq!(failure.get("exit_code").uint(), 2);
    assert!(failure.get("message").str().contains("already exists"));
    assert_eq!(rig.server.stats().connections_opened, 0);
    assert_eq!(std::fs::read(target.join("mine")).unwrap(), b"keep");
    let human = rig.download(&["--download-only"]).await;
    assert_eq!(human.code(), 2);
    assert_eq!(
        human.stderr(),
        format!(
            "fusenet: {} already exists and is not an empty directory\n  fusenet never overwrites; move it away, or pass another --output\n",
            target.display()
        )
    );
    assert_eq!(
        failure.get("hint").str(),
        "fusenet never overwrites; move it away, or pass another --output"
    );
    assert_eq!(human.stdout(), "");
}

#[tokio::test(flavor = "multi_thread")]
async fn missing_articles_without_par2_exit_4_and_a_rerun_resumes_what_was_kept() {
    let source = files_source(&[("a.bin", 450_000), ("b.bin", 100_000)], 100_000);
    let rig = Rig::start(
        source.clone(),
        Faults {
            missing: [source.message_id(0, 2), source.message_id(0, 5)].into(),
            ..Faults::default()
        },
        false,
    )
    .await;
    let run = rig.download(&["--json"]).await;
    assert_eq!(run.code(), 4, "{}", run.stderr());
    let failure = run.last_event();
    assert_eq!(failure.event(), "failed");
    assert_eq!(failure.get("error").str(), "incomplete");
    assert!(
        failure
            .get("message")
            .str()
            .starts_with("2 of 6 segments are missing"),
        "{}",
        failure.get("message").str()
    );
    let missing: Vec<_> = run
        .events()
        .iter()
        .filter(|e| e.event() == "segment_missing")
        .map(|e| {
            (
                e.get("file").uint(),
                e.get("segment").uint(),
                e.get("reason").str().to_owned(),
            )
        })
        .collect();
    assert_eq!(missing.len(), 2);
    assert!(missing.contains(&(0, 1, "article_not_found".to_owned())));
    assert!(!rig.scratch.out().join("post").exists());
    let kept: Vec<_> = std::fs::read_dir(rig.scratch.work()).unwrap().collect();
    assert_eq!(kept.len(), 1);
    let files = kept[0].as_ref().unwrap().path().join("files");
    assert_eq!(
        std::fs::metadata(files.join("a.bin")).unwrap().len(),
        450_000
    );
    let again = rig.download(&["--json"]).await;
    assert_eq!(again.code(), 4, "the same articles are still missing");
    let resumed = again
        .events()
        .into_iter()
        .find(|event| event.event() == "resumed")
        .expect("the rerun continues the earlier run");
    assert_eq!(resumed.get("segments").uint(), 4);
    assert_eq!(resumed.get("bytes").uint(), 400_000);
    let asked = |part| {
        rig.server
            .stats()
            .body_count(&rig.source.message_id(0, part))
    };
    assert_eq!((asked(1), asked(2), asked(5)), (1, 2, 2));
}

#[tokio::test(flavor = "multi_thread")]
async fn missing_articles_nothing_can_repair_fail_the_job_but_download_only_keeps_the_files() {
    let source = post_with_par2();
    let rig = Rig::start(
        source.clone(),
        Faults {
            missing: [source.message_id(0, 3)].into(),
            ..Faults::default()
        },
        false,
    )
    .await;
    let run = rig.download(&["--json"]).await;
    assert_eq!(run.code(), 4, "{}", run.stderr());
    let failed = run.last_event();
    assert_eq!(failed.event(), "failed");
    assert_eq!(failed.get("error").str(), "incomplete");
    assert_eq!(failed.get("exit_code").uint(), 4);
    assert!(
        failed
            .get("message")
            .str()
            .starts_with("1 of 17 segments is missing"),
        "the 15 scheduled and the 2 of the volume fetched in the noise index's place: {}",
        failed.get("message").str()
    );
    assert!(failed.get("hint").str().contains("rerun"));
    assert!(!rig.scratch.out().join("post").exists());
    let human = rig.download(&[]).await;
    assert_eq!(human.code(), 4);
    assert!(
        human.stderr().contains("1 of 17 segments is missing"),
        "{}",
        human.stderr()
    );
    let _ = std::fs::remove_dir_all(rig.scratch.out());
    let _ = std::fs::remove_dir_all(rig.scratch.work());
    let download_only = rig.download(&["--json", "--download-only"]).await;
    assert_eq!(
        download_only.code(),
        4,
        "download-only still says the files are not whole"
    );
    let done = download_only.last_event();
    assert_eq!(done.event(), "completed");
    assert_eq!(done.get("missing").arr().len(), 1);
    assert!(
        done.get("message").str().contains("does not repair"),
        "{}",
        done.get("message").str()
    );
    assert!(rig.output("movie.part1.rar").is_file());
    assert!(rig.output("movie.par2").is_file());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_corrupt_article_is_reported_as_missing_with_its_reason() {
    let source = files_source(&[("a.bin", 300_000)], 100_000);
    let rig = Rig::start(
        source.clone(),
        Faults {
            corrupt: [source.message_id(0, 2)].into(),
            ..Faults::default()
        },
        false,
    )
    .await;
    let run = rig.download(&["--json", "--download-only"]).await;
    assert_eq!(run.code(), 4);
    let missing = run.last_event().get("missing").arr().to_vec();
    assert_eq!(missing.len(), 1);
    assert_eq!(missing[0].get("reason").str(), "corrupt_crcmismatch");
}

#[tokio::test(flavor = "multi_thread")]
async fn hostile_names_in_the_articles_stay_inside_the_output_directory() {
    let source = ArticleSource::Files {
        files: vec![
            ("../../outside.bin".into(), noise(1, 120_000)),
            ("ok.bin".into(), noise(2, 120_000)),
            ("a/b.bin".into(), noise(3, 10)),
        ],
        part_size: 100_000,
    };
    let rig = Rig::plain(source).await;
    let run = rig.download(&["--json", "--download-only"]).await;
    assert_eq!(run.code(), 0, "{}", run.stderr());
    let events = run.events();
    assert_eq!(names_in(&events), ["file-0", "ok.bin", "file-2"]);
    let warned: Vec<_> = events
        .iter()
        .filter(|e| e.event() == "warning")
        .map(|e| e.get("kind").str().to_owned())
        .collect();
    assert_eq!(warned, ["unsafe_file_name", "unsafe_file_name"]);
    assert!(!rig.scratch.root.join("outside.bin").exists());
    assert!(!rig.scratch.out().join("outside.bin").exists());
    assert_eq!(sha256_file(&rig.output("file-0")), rig.expected(0));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_wrong_password_exits_3_and_names_the_failure() {
    let rig = Rig::plain(files_source(&[("a.bin", 120_000)], 100_000)).await;
    let config = rig.config(&Setup {
        password: Password::Wrong,
        ..rig.setup()
    });
    let run = rig
        .download_with(&config, &["--json", "--download-only"], &[])
        .await;
    assert_eq!(run.code(), 3, "{}", run.stderr());
    let failure = run.last_event();
    assert_eq!(failure.get("error").str(), "server_failure");
    assert!(
        failure
            .get("message")
            .str()
            .contains("authentication failed"),
        "{failure:?}"
    );
    assert!(
        run.events()
            .iter()
            .any(|e| e.event() == "server_unavailable")
    );
    assert_eq!(rig.server.stats().total_bodies(), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_that_is_not_there_exits_3() {
    let rig = Rig::plain(files_source(&[("a.bin", 120_000)], 100_000)).await;
    let port = rig.server.addr().port();
    let config = write_config(&rig.scratch, port, &rig.setup());
    rig.server.shutdown().await;
    let mut args = vec![
        "download".to_owned(),
        rig.scratch.nzb().display().to_string(),
        "-o".to_owned(),
        rig.scratch.out().display().to_string(),
        "--config".to_owned(),
        config.display().to_string(),
        "--download-only".to_owned(),
    ];
    args.push("--json".into());
    let run = run_binary(args, vec![]).await;
    assert_eq!(run.code(), 3, "{}", run.stderr());
    assert!(
        run.last_event()
            .get("message")
            .str()
            .contains("unreachable")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_password_can_come_from_the_environment() {
    let rig = Rig::plain(files_source(&[("a.bin", 120_000)], 100_000)).await;
    let config = rig.config(&Setup {
        password: Password::Env("FUSENET_TEST_PASSWORD"),
        ..rig.setup()
    });
    let missing = rig.download_with(&config, &["--download-only"], &[]).await;
    assert_eq!(missing.code(), 2);
    assert!(
        missing.stderr().contains("FUSENET_TEST_PASSWORD"),
        "{}",
        missing.stderr()
    );
    let set = rig
        .download_with(
            &config,
            &["--download-only"],
            &[("FUSENET_TEST_PASSWORD", PASSWORD)],
        )
        .await;
    assert_eq!(set.code(), 0, "{}", set.stderr());
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_password_in_a_config_others_can_read_earns_a_warning_but_still_works() {
    use std::os::unix::fs::PermissionsExt;
    let rig = Rig::plain(files_source(&[("a.bin", 120_000)], 100_000)).await;
    let config = rig.config(&rig.setup());
    std::fs::set_permissions(&config, std::fs::Permissions::from_mode(0o644)).unwrap();
    let run = rig.download_with(&config, &["--download-only"], &[]).await;
    assert_eq!(run.code(), 0);
    assert!(run.stderr().contains("chmod 600"), "{}", run.stderr());
    assert!(!run.stderr().contains(PASSWORD));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_rate_that_is_not_a_rate_exits_2_in_the_flag_and_in_the_config() {
    let rig = Rig::plain(files_source(&[("a.bin", 120_000)], 100_000)).await;
    let bad_rate = rig.download(&["--rate", "fast"]).await;
    assert_eq!(bad_rate.code(), 2);
    assert!(
        bad_rate.stderr().contains("--rate"),
        "{}",
        bad_rate.stderr()
    );
    let in_config = rig.config(&rig.setup());
    let text = std::fs::read_to_string(&in_config).unwrap();
    std::fs::write(&in_config, format!("rate_limit = \"quickly\"\n{text}")).unwrap();
    let limited = rig.download_with(&in_config, &[], &[]).await;
    assert_eq!(limited.code(), 2);
    assert!(
        limited.stderr().contains("rate_limit"),
        "{}",
        limited.stderr()
    );
    assert_eq!(rig.server.stats().connections_opened, 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn bad_input_exits_2_with_a_message() {
    let rig = Rig::plain(files_source(&[("a.bin", 120_000)], 100_000)).await;
    let config = rig.config(&rig.setup());
    let cases: Vec<(Vec<String>, &str)> = vec![
        (
            vec![
                "download".into(),
                "/no/such/file.nzb".into(),
                "--config".into(),
                config.display().to_string(),
            ],
            "cannot read /no/such/file.nzb",
        ),
        (
            vec![
                "download".into(),
                rig.scratch.nzb().display().to_string(),
                "--config".into(),
                "/no/such/config.toml".into(),
            ],
            "cannot read the config file",
        ),
    ];
    for (args, wants) in cases {
        let run = run_binary(args, vec![]).await;
        assert_eq!(run.code(), 2, "{wants}");
        assert!(run.stderr().contains(wants), "{wants}: {}", run.stderr());
    }
    let garbage = rig.scratch.root.join("garbage.nzb");
    std::fs::write(&garbage, b"this is not xml").unwrap();
    let run = run_binary(
        vec![
            "download".into(),
            garbage.display().to_string(),
            "--config".into(),
            config.display().to_string(),
            "-o".into(),
            rig.scratch.out().display().to_string(),
            "--json".into(),
        ],
        vec![],
    )
    .await;
    assert_eq!(run.code(), 2);
    assert_eq!(run.last_event().get("error").str(), "invalid_nzb");
    let both = rig.download(&["--no-unpack", "--download-only"]).await;
    assert_eq!(both.code(), 2, "clap rejects conflicting flags");
    assert!(
        both.stderr().contains("cannot be used with"),
        "{}",
        both.stderr()
    );
    assert_eq!(rig.server.stats().connections_opened, 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn no_unpack_and_keep_are_accepted() {
    let rig = Rig::plain(files_source(&[("a.bin", 120_000)], 100_000)).await;
    let run = rig.download(&["--no-unpack", "--keep", "--json"]).await;
    assert_eq!(run.code(), 0, "{}", run.stderr());
    assert!(run.events().iter().all(|e| e.event() != "warning"));
    assert_eq!(sha256_file(&rig.output("a.bin")), rig.expected(0));
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn ctrl_c_stops_the_job_cleanly_with_exit_130_and_keeps_the_partial_files() {
    use std::io::{BufRead, BufReader};
    use std::process::{Command, Stdio};
    let source = files_source(&[("a.bin", 6_000_000)], 100_000);
    // The server holds the last article, so the job is still downloading when the signal comes.
    let last = last_article(&source, 0);
    let rig = Rig::start(
        source,
        Faults {
            slow_bytes_per_sec: Some(800_000),
            hold: [last].into(),
            ..Faults::default()
        },
        false,
    )
    .await;
    let config = rig.config(&rig.setup());
    let nzb = rig.scratch.nzb();
    let out = rig.scratch.out();
    let outcome = tokio::task::spawn_blocking(move || {
        let mut child = Command::new(fusenet_binary())
            .args(["download", "--json", "--download-only", "--config"])
            .arg(&config)
            .arg("-o")
            .arg(&out)
            .arg(&nzb)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
        let mut seen = Vec::new();
        let mut interrupted = false;
        while let Some(Ok(line)) = lines.next() {
            let event = Json::parse(&line);
            if !interrupted
                && event.event() == "progress"
                && event.get("bytes_done").uint() > 200_000
            {
                let status = Command::new("kill")
                    .args(["-INT", &child.id().to_string()])
                    .status()
                    .unwrap();
                assert!(status.success());
                interrupted = true;
            }
            seen.push(event);
        }
        let status = child.wait().unwrap();
        (status.code(), seen)
    })
    .await
    .unwrap();
    let (code, events) = outcome;
    assert_eq!(code, Some(130));
    let failure = events.last().unwrap();
    assert_eq!(failure.event(), "failed");
    assert_eq!(failure.get("error").str(), "interrupted");
    assert_eq!(failure.get("exit_code").uint(), 130);
    let kept: Vec<_> = std::fs::read_dir(rig.scratch.work()).unwrap().collect();
    assert_eq!(kept.len(), 1);
    let work = kept[0].as_ref().unwrap().path();
    assert_eq!(
        std::fs::metadata(work.join("partial/file-0"))
            .unwrap()
            .len(),
        6_000_000
    );
    assert!(work.join("journal").is_file());
    assert!(!rig.scratch.out().join("post").exists());
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_closed_stdout_ends_the_process_with_the_io_exit_code_instead_of_a_panic() {
    use std::io::{BufRead, BufReader};
    use std::process::{Command, Stdio};
    let rig = Rig::start(
        files_source(&[("a.bin", 6_000_000)], 100_000),
        Faults {
            slow_bytes_per_sec: Some(500_000),
            ..Faults::default()
        },
        false,
    )
    .await;
    let config = rig.config(&rig.setup());
    let args = rig.download_args(&config, &["--download-only"]);
    let (code, stderr) = tokio::task::spawn_blocking(move || {
        let mut child = Command::new(fusenet_binary())
            .args(&args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdout = BufReader::new(child.stdout.take().unwrap());
        let mut first = String::new();
        stdout.read_line(&mut first).unwrap();
        drop(stdout);
        let output = child.wait_with_output().unwrap();
        (
            output.status.code(),
            String::from_utf8_lossy(&output.stderr).into_owned(),
        )
    })
    .await
    .unwrap();
    assert_eq!(code, Some(7), "{stderr}");
    assert!(stderr.contains("cannot write to stdout"), "{stderr}");
    assert!(!stderr.contains("panicked"), "{stderr}");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_rate_flag_holds_the_download_to_the_limit() {
    let rig = Rig::plain(files_source(&[("a.bin", 4 * 1024 * 1024)], 512 * 1024)).await;
    let started = std::time::Instant::now();
    let run = rig
        .download(&["--json", "--download-only", "--rate", "1MiB/s"])
        .await;
    let took = started.elapsed();
    assert_eq!(run.code(), 0, "{}", run.stderr());
    assert_eq!(sha256_file(&rig.output("a.bin")), rig.expected(0));
    // timing: the limiter's own clock sets this lower bound, and a slow machine only adds to it.
    assert!(
        took >= std::time::Duration::from_millis(3300),
        "4 MiB at 1 MiB/s took only {took:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "perf: a rate limit does not hold a download far below it, 4 MiB at 1 MiB/s in under 8 s; run with cargo test -p fusenet-cli --test cli download::the_rate_flag_does_not_slow_the_download_far_below_the_limit -- --ignored"]
async fn the_rate_flag_does_not_slow_the_download_far_below_the_limit() {
    let rig = Rig::plain(files_source(&[("a.bin", 4 * 1024 * 1024)], 512 * 1024)).await;
    let started = std::time::Instant::now();
    let run = rig
        .download(&["--json", "--download-only", "--rate", "1MiB/s"])
        .await;
    let took = started.elapsed();
    assert_eq!(run.code(), 0, "{}", run.stderr());
    // timing: a promise about speed, so this test is ignored by default and run on a quiet machine.
    assert!(took < std::time::Duration::from_secs(8), "{took:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_rate_in_the_config_file_applies_and_the_flag_overrides_it() {
    let rig = Rig::plain(files_source(&[("a.bin", 3 * 1024 * 1024)], 512 * 1024)).await;
    let config = rig.config(&rig.setup());
    let text = std::fs::read_to_string(&config).unwrap();
    std::fs::write(&config, format!("rate_limit = \"1MiB/s\"\n{text}")).unwrap();
    let started = std::time::Instant::now();
    let slow = rig
        .download_with(&config, &["--json", "--download-only"], &[])
        .await;
    assert_eq!(slow.code(), 0, "{}", slow.stderr());
    // timing: the limiter's own clock sets this lower bound, and a slow machine only adds to it.
    assert!(
        started.elapsed() >= std::time::Duration::from_millis(2200),
        "{:?}",
        started.elapsed()
    );
    std::fs::remove_dir_all(rig.scratch.out()).unwrap();
    // At the file's 16 KiB/s the 3 MiB would take over three minutes, so a run inside one minute
    // is one the flag set free.
    std::fs::write(&config, format!("rate_limit = \"16KiB/s\"\n{text}")).unwrap();
    let started = std::time::Instant::now();
    let fast = rig
        .download_with(
            &config,
            &["--json", "--download-only", "--rate", "500MiB/s"],
            &[],
        )
        .await;
    assert_eq!(fast.code(), 0, "{}", fast.stderr());
    // timing: the run takes a second or two, which a slow machine does not stretch to a minute,
    // and under the file's 16 KiB/s it would take over 190 s.
    assert!(started.elapsed() < std::time::Duration::from_secs(60));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_post_whose_par2_index_is_gone_and_whose_subjects_overstate_its_articles_unpacks() {
    let case = "dod4-stored-multivolume";
    let source = fixture_source(case, 10_000);
    let rig = Rig::start(
        source.clone(),
        Faults {
            missing: ids_of_named(&source, "archive.par2").into_iter().collect(),
            ..Faults::default()
        },
        false,
    )
    .await;
    let nzb = std::fs::read_to_string(rig.scratch.nzb()).unwrap();
    std::fs::write(rig.scratch.nzb(), with_subject_totals_raised(&nzb, 3)).unwrap();
    let run = rig.download(&["--json"]).await;
    let done = run.last_event();
    assert_eq!(run.code(), 0, "{done:?}");
    assert_eq!(tree_hashes(&rig.out_dir()), expected_outputs(case));
    assert_eq!(done.event(), "completed");
    assert_eq!(
        done.get("missing").arr().len(),
        1,
        "the index's one article"
    );
    assert_eq!(
        done.get("unlisted_segments").uint(),
        3,
        "only the absent index's"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_nzb_cut_short_of_the_total_its_subject_gives_still_fails_without_par2() {
    let source = files_source(&[("a.bin", 500_000)], 100_000);
    let rig = Rig::plain(source.clone()).await;
    let nzb = std::fs::read_to_string(rig.scratch.nzb()).unwrap();
    let last = source.message_id(0, 5);
    let cut: Vec<&str> = nzb
        .lines()
        .filter(|line| !(line.contains("<segment ") && line.contains(&last)))
        .collect();
    std::fs::write(rig.scratch.nzb(), cut.join("\n")).unwrap();
    let run = rig.download(&["--json"]).await;
    assert_eq!(run.code(), 4, "{}", run.stderr());
    let failed = run.last_event();
    assert_eq!(failed.event(), "failed");
    assert!(
        failed
            .get("message")
            .str()
            .contains("1 of 5 segments is missing"),
        "{failed:?}"
    );
}
