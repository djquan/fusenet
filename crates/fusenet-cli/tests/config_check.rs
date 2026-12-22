//! `fusenet config check` against real servers: good logins, bad ones, a port nobody listens
//! on, a server with no room, and TLS with and without the test CA. Also a config file that
//! both commands refuse.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use fusenet_testserver::Faults;
use support::*;

fn post() -> fusenet_testserver::ArticleSource {
    files_source(&[("a.bin", 1_000)], 1_000)
}

async fn check(rig: &Rig, config: &std::path::Path, extra: &[&str]) -> Run {
    let mut args = vec![
        "config".to_owned(),
        "check".to_owned(),
        "--config".to_owned(),
        config.display().to_string(),
    ];
    args.extend(extra.iter().map(|arg| (*arg).to_owned()));
    let _ = rig;
    run_binary(args, Vec::new()).await
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_that_accepts_the_login_is_ok_and_the_command_exits_0() {
    let rig = Rig::plain(post()).await;
    let config = rig.config(&rig.setup());
    let run = check(&rig, &config, &[]).await;
    assert_eq!(run.code(), 0, "{}", run.stderr());
    let port = rig.server.addr().port();
    let line = run.stdout().lines().next().unwrap();
    assert!(
        line.starts_with(&format!("server 1 127.0.0.1:{port}: ok (")),
        "{line}"
    );
    assert_eq!(run.stdout().lines().count(), 1);
    assert_eq!(run.stderr(), "");
    let stats = rig.server.stats();
    assert_eq!(stats.auth_successes, 1);
    assert_eq!(stats.bodies.len(), 0, "nothing was downloaded");
    support::eventually("the check's QUIT", || rig.server.stats().quits >= 1).await;
    assert_eq!(rig.server.stats().quits, 1, "the check says goodbye once");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_wrong_password_is_named_and_exits_3() {
    let rig = Rig::plain(post()).await;
    let config = rig.config(&Setup {
        password: Password::Wrong,
        ..rig.setup()
    });
    let run = check(&rig, &config, &[]).await;
    assert_eq!(run.code(), 3, "{}", run.stderr());
    assert!(
        run.stdout().contains("authentication failed"),
        "{}",
        run.stdout()
    );
    assert!(
        !run.stdout()
            .contains("authentication failed: authentication failed"),
        "the failure names its kind once: {}",
        run.stdout()
    );
    assert!(
        run.stderr().contains("1 of 1 servers cannot be used"),
        "{}",
        run.stderr()
    );
    let json = check(&rig, &config, &["--json"]).await;
    assert_eq!(json.code(), 3);
    let events = json.events();
    assert_eq!(events[0].event(), "server");
    assert_eq!(events[0].get("status").str(), "auth_failed");
    assert_eq!(events[0].get("server").uint(), 0);
    assert!(events[0].get("message").str().contains("authentication"));
    assert_eq!(events[1].event(), "checked");
    assert_eq!(events[1].get("failed").uint(), 1);
    assert_eq!(events[1].get("exit_code").uint(), 3);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_with_no_login_in_the_file_that_wants_one_exits_3_and_one_that_does_not_is_ok() {
    let rig = Rig::plain(post()).await;
    let open = fusenet_testserver::TestServer::start(fusenet_testserver::ServerConfig::new(post()))
        .await
        .unwrap();
    let nameless = Setup {
        password: Password::None,
        ..rig.setup()
    };
    let config = rig.config(&nameless);
    let run = check(&rig, &config, &[]).await;
    assert_eq!(run.code(), 3, "{}", run.stdout());
    assert!(
        run.stdout().contains("authentication failed")
            && run.stdout().contains("check `username` and the password"),
        "{}",
        run.stdout()
    );
    let json = check(&rig, &config, &["--json"]).await;
    assert_eq!(json.events()[0].get("status").str(), "auth_failed");

    let config = write_config(&rig.scratch, open.addr().port(), &nameless);
    let run = check(&rig, &config, &[]).await;
    assert_eq!(run.code(), 0, "{}", run.stdout());
    assert!(run.stdout().contains(": ok ("), "{}", run.stdout());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_port_nobody_listens_on_is_unreachable() {
    let rig = Rig::plain(post()).await;
    let dead = support::ClosedPort::new();
    let config = write_config(&rig.scratch, dead.port, &Setup::default());
    let run = check(&rig, &config, &[]).await;
    assert_eq!(run.code(), 3, "{}", run.stderr());
    assert!(run.stdout().contains("unreachable"), "{}", run.stdout());
    let json = check(&rig, &config, &["--json"]).await;
    assert_eq!(json.events()[0].get("status").str(), "unreachable");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_with_no_room_is_a_connection_limit_not_a_bad_login() {
    let rig = Rig::start(
        post(),
        Faults {
            too_many_connections_after: Some(0),
            ..Faults::default()
        },
        false,
    )
    .await;
    let config = rig.config(&rig.setup());
    let run = check(&rig, &config, &["--json"]).await;
    assert_eq!(run.code(), 3, "{}", run.stderr());
    assert_eq!(run.events()[0].get("status").str(), "connection_limit");
}

#[tokio::test(flavor = "multi_thread")]
async fn text_counts_servers_from_1_while_json_keeps_the_0_based_index_of_the_same_server() {
    let rig = Rig::plain(post()).await;
    let backup = another_server(&rig.source, Faults::default()).await;
    let config = rig.config(&Setup {
        extra: server_table(backup.addr().port(), 1, 2),
        ..rig.setup()
    });
    let json = check(&rig, &config, &["--json"]).await;
    let text = check(&rig, &config, &[]).await;
    assert_eq!(json.code(), 0, "{}", json.stderr());
    assert_eq!(text.code(), 0, "{}", text.stderr());
    let events = json.events();
    let lines: Vec<&str> = text.stdout().lines().collect();
    assert_eq!(lines.len(), 2, "{lines:?}");
    for (event, line) in events[..2].iter().zip(&lines) {
        let index = event.get("server").uint();
        let address = event.get("address").str();
        assert!(
            line.starts_with(&format!("server {} {address}: ", index + 1)),
            "json server {index}, text {line}"
        );
    }
    assert_eq!(events[0].get("server").uint(), 0);
    assert_eq!(events[1].get("server").uint(), 1);
    backup.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn every_server_is_listed_in_config_order_and_one_bad_one_fails_the_command() {
    let rig = Rig::plain(post()).await;
    let backup = another_server(&rig.source, Faults::default()).await;
    let broken = another_server(
        &rig.source,
        Faults {
            auth_fail: true,
            ..Faults::default()
        },
    )
    .await;
    let config = rig.config(&Setup {
        extra: format!(
            "{}{}",
            server_table(broken.addr().port(), 1, 2),
            server_table(backup.addr().port(), 2, 2)
        ),
        ..rig.setup()
    });
    let run = check(&rig, &config, &["--json"]).await;
    assert_eq!(run.code(), 3, "{}", run.stderr());
    let events = run.events();
    let statuses: Vec<String> = events[..3]
        .iter()
        .map(|event| event.get("status").str().to_owned())
        .collect();
    assert_eq!(statuses, ["ok", "auth_failed", "ok"]);
    let servers: Vec<u64> = events[..3]
        .iter()
        .map(|event| event.get("server").uint())
        .collect();
    assert_eq!(servers, [0, 1, 2]);
    assert_eq!(events[3].get("servers").uint(), 3);
    assert_eq!(events[3].get("failed").uint(), 1);
    let human = check(&rig, &config, &[]).await;
    assert_eq!(human.code(), 3);
    let lines: Vec<&str> = human.stdout().lines().collect();
    assert_eq!(lines.len(), 4, "{lines:?}");
    assert!(lines[1].contains("authentication failed"), "{lines:?}");
    assert_eq!(
        lines[2],
        "  check `username` and the password of this server in the config file"
    );
    assert!(lines[3].starts_with("server 3 "), "{lines:?}");
    assert_eq!(
        events[1].get("hint").str(),
        "check `username` and the password of this server in the config file"
    );
    assert!(human.stderr().contains("1 of 3 servers cannot be used"));
    backup.shutdown().await;
    broken.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn tls_is_ok_with_the_ca_file_and_names_the_certificate_without_it() {
    let rig = Rig::start(post(), Faults::default(), true).await;
    let with_ca = rig.config(&rig.setup());
    let run = check(&rig, &with_ca, &[]).await;
    assert_eq!(run.code(), 0, "{}{}", run.stdout(), run.stderr());
    assert!(run.stdout().contains(": ok ("), "{}", run.stdout());

    let without_ca = rig.config(&Setup {
        tls: false,
        ..rig.setup()
    });
    let text = std::fs::read_to_string(&without_ca)
        .unwrap()
        .replace("tls = false", "tls = true");
    std::fs::write(&without_ca, text).unwrap();
    let run = check(&rig, &without_ca, &["--json"]).await;
    assert_eq!(run.code(), 3, "{}", run.stderr());
    let server = &run.events()[0];
    assert_eq!(
        server.get("status").str(),
        "protocol",
        "a certificate no retry fixes is not an outage"
    );
    assert!(
        server
            .get("message")
            .str()
            .to_lowercase()
            .contains("certificate"),
        "{}",
        server.get("message").str()
    );
    let human = check(&rig, &without_ca, &[]).await;
    assert!(human.stdout().contains("`ca_file`"), "{}", human.stdout());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_config_that_is_not_usable_exits_2_and_says_why() {
    let rig = Rig::plain(post()).await;
    let missing = rig.scratch.root.join("none.toml");
    let run = check(&rig, &missing, &[]).await;
    assert_eq!(run.code(), 2);
    assert!(run.stderr().contains("cannot read the config file"));

    let no_servers = rig.scratch.root.join("empty.toml");
    std::fs::write(&no_servers, "work_dir = \"/tmp/x\"\n").unwrap();
    let run = check(&rig, &no_servers, &[]).await;
    assert_eq!(run.code(), 2);
    assert!(
        run.stderr().contains("has no [[server]] table"),
        "{}",
        run.stderr()
    );
    let json = check(&rig, &no_servers, &["--json"]).await;
    assert_eq!(json.code(), 2);
    assert_eq!(json.last_event().get("error").str(), "config");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_closed_stdout_is_an_io_failure_not_a_panic() {
    let rig = Rig::plain(post()).await;
    let config = rig.config(&rig.setup());
    for json in [false, true] {
        let mut args = vec![
            "config".to_owned(),
            "check".to_owned(),
            "--config".to_owned(),
            config.display().to_string(),
        ];
        if json {
            args.push("--json".to_owned());
        }
        let (code, stderr) = tokio::task::spawn_blocking(move || {
            // The pipe's reading end is closed before the child starts, so its first write to
            // stdout fails however soon it comes.
            let (reader, writer) = std::io::pipe().unwrap();
            drop(reader);
            let child = std::process::Command::new(fusenet_binary())
                .args(&args)
                .stdin(std::process::Stdio::null())
                .stdout(writer)
                .stderr(std::process::Stdio::piped())
                .spawn()
                .unwrap();
            let output = child.wait_with_output().unwrap();
            (
                output.status.code(),
                String::from_utf8_lossy(&output.stderr).into_owned(),
            )
        })
        .await
        .unwrap();
        assert_eq!(code, Some(7), "json {json}: {stderr}");
        assert!(
            stderr.contains("cannot write to stdout"),
            "json {json}: {stderr}"
        );
        assert!(!stderr.contains("panicked"), "json {json}: {stderr}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_password_that_is_not_a_string_is_refused_by_both_commands_without_being_printed() {
    let scratch = Scratch::new("unquoted-password");
    for value in ["90817263", "true", "90817.263"] {
        let config = scratch.config();
        std::fs::write(
            &config,
            format!("[[server]]\nhost = \"127.0.0.1\"\nusername = \"u\"\npassword = {value}\n"),
        )
        .unwrap();
        let config = config.display().to_string();
        let nzb = scratch.nzb().display().to_string();
        let check = ["config", "check", "--config", &config];
        let download = ["download", &nzb, "--config", &config];
        for args in [&check[..], &download[..]] {
            for json in [false, true] {
                let mut args: Vec<String> = args.iter().map(|arg| (*arg).to_owned()).collect();
                if json {
                    args.push("--json".to_owned());
                }
                let run = run_binary(args.clone(), Vec::new()).await;
                let shown = format!("{}{}", run.stdout(), run.stderr());
                assert_eq!(run.code(), 2, "{args:?}: {shown}");
                assert!(!shown.contains(value), "{args:?} prints {value}: {shown}");
                let message = if json {
                    let failed = run.last_event();
                    assert_eq!(failed.get("error").str(), "config", "{args:?}");
                    failed.get("message").str().to_owned()
                } else {
                    run.stderr().to_owned()
                };
                assert!(
                    message.contains("line 4: `password` must be a quoted string"),
                    "{args:?}: {message}"
                );
            }
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_environment_names_the_config_when_no_flag_does_and_the_flag_wins() {
    let rig = Rig::plain(post()).await;
    let config = rig.config(&rig.setup());
    let nowhere = rig.scratch.root.join("nowhere");
    let xdg = ("XDG_CONFIG_HOME".to_owned(), nowhere.display().to_string());
    let named = ("FUSENET_CONFIG".to_owned(), config.display().to_string());
    let args = |extra: &[&str]| -> Vec<String> {
        ["config", "check"]
            .iter()
            .chain(extra)
            .map(|a| (*a).to_owned())
            .collect()
    };
    let run = run_binary(args(&[]), vec![xdg.clone(), named.clone()]).await;
    assert_eq!(run.code(), 0, "{}", run.stderr());
    assert!(run.stdout().contains(": ok ("), "{}", run.stdout());

    let broken = (
        "FUSENET_CONFIG".to_owned(),
        rig.scratch.root.join("absent.toml").display().to_string(),
    );
    let flagged = args(&["--config", &config.display().to_string()]);
    let run = run_binary(flagged, vec![xdg.clone(), broken.clone()]).await;
    assert_eq!(
        run.code(),
        0,
        "the flag wins over the variable: {}",
        run.stderr()
    );

    let run = run_binary(args(&[]), vec![xdg.clone(), broken]).await;
    assert_eq!(run.code(), 2);
    assert!(run.stderr().contains("absent.toml"), "{}", run.stderr());

    let run = run_binary(args(&[]), vec![xdg.clone()]).await;
    assert_eq!(run.code(), 2);
    assert!(
        run.stderr()
            .contains(&format!("{}/fusenet/config.toml", nowhere.display())),
        "with neither, the XDG default: {}",
        run.stderr()
    );

    let download = vec![
        "download".to_owned(),
        rig.scratch.nzb().display().to_string(),
        "-o".to_owned(),
        rig.scratch.out().display().to_string(),
        "--json".to_owned(),
    ];
    let run = run_binary(download, vec![xdg, named]).await;
    assert_eq!(run.code(), 0, "download reads it too: {}", run.stderr());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_disabled_server_is_not_used_and_the_others_keep_their_place_in_the_file() {
    let rig = Rig::plain(post()).await;
    let closed = support::ClosedPort::new();
    let dead = closed.port;
    let config = rig.config(&Setup {
        extra: String::new(),
        ..rig.setup()
    });
    let real = std::fs::read_to_string(&config).unwrap();
    let (head, server) = real.split_once("[[server]]").unwrap();
    std::fs::write(
        &config,
        format!(
            "{head}[[server]]\nname = \"dead\"\nenabled = false\nhost = \"127.0.0.1\"\nport = {dead}\ntls = false\n\n[[server]]{server}"
        ),
    )
    .unwrap();
    let json = check(&rig, &config, &["--json"]).await;
    assert_eq!(json.code(), 0, "{}", json.stderr());
    let events = json.events();
    assert_eq!(
        events.len(),
        2,
        "one server event and the summary: {events:?}"
    );
    assert_eq!(events[0].get("status").str(), "ok");
    assert_eq!(
        events[0].get("server").uint(),
        1,
        "the second table of the file"
    );
    assert_eq!(events[1].get("servers").uint(), 1);
    let human = check(&rig, &config, &[]).await;
    assert!(
        human.stdout().starts_with("server 2 127.0.0.1:"),
        "{}",
        human.stdout()
    );
    let download = rig.download_with(&config, &[], &[]).await;
    assert_eq!(download.code(), 0, "{}", download.stderr());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_config_whose_servers_are_all_disabled_says_so() {
    let rig = Rig::plain(post()).await;
    let config = rig.scratch.root.join("off.toml");
    std::fs::write(
        &config,
        "work_dir = \"/tmp/x\"\n[[server]]\nenabled = false\nhost = \"a\"\n",
    )
    .unwrap();
    let run = check(&rig, &config, &[]).await;
    assert_eq!(run.code(), 2);
    assert!(
        run.stderr()
            .contains("has no enabled [[server]] table; set `enabled = true` on one of them"),
        "{}",
        run.stderr()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_password_can_be_read_from_a_file_next_to_the_config() {
    let rig = Rig::plain(post()).await;
    std::fs::write(
        rig.scratch.root.join("news-password"),
        format!("{PASSWORD}\n"),
    )
    .unwrap();
    let config = rig.config(&Setup {
        password: Password::None,
        extra: format!("username = \"{USER}\"\npassword_file = \"news-password\"\n"),
        ..rig.setup()
    });
    let run = check(&rig, &config, &[]).await;
    assert_eq!(run.code(), 0, "{}", run.stderr());
    let missing = rig.config(&Setup {
        password: Password::None,
        extra: format!("username = \"{USER}\"\npassword_file = \"absent\"\n"),
        ..rig.setup()
    });
    let run = check(&rig, &missing, &[]).await;
    assert_eq!(run.code(), 2);
    assert!(
        run.stderr().contains(
            "in [[server]] number 1: `password_file` names a file that is missing or empty"
        ),
        "{}",
        run.stderr()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_written_for_the_web_server_is_read_by_both_commands_and_a_bad_web_key_stops_them() {
    let rig = Rig::plain(post()).await;
    let web = "\n[web]\nlisten = \"0.0.0.0:7272\"\nauth = \"required\"\n\n[downloads]\ndefault_pp = 3\n\n[[category]]\nname = \"tv\"\nnewznab = [5000]\n\n[[indexer]]\nid = 3\nname = \"geek\"\nurl = \"https://geek.example\"\napi_key_env = \"GEEK_KEY\"\n";
    let config = rig.config(&Setup {
        extra: web.to_owned(),
        ..rig.setup()
    });
    let run = check(&rig, &config, &[]).await;
    assert_eq!(run.code(), 0, "{}", run.stderr());
    let download = rig.download_with(&config, &[], &[]).await;
    assert_eq!(download.code(), 0, "{}", download.stderr());

    let bad = rig.config(&Setup {
        extra: "\n[web]\nlisten = \"everywhere\"\n".to_owned(),
        ..rig.setup()
    });
    for run in [
        check(&rig, &bad, &[]).await,
        rig.download_with(&bad, &[], &[]).await,
    ] {
        assert_eq!(run.code(), 2);
        let shown = format!("{}{}", run.stdout(), run.stderr());
        assert!(
            shown.contains("in [web], listen: `everywhere` is not an address with a port"),
            "{shown}"
        );
    }
}
