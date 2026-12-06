//! `fusenet health`, the command a container's health check runs: it reads the config file,
//! finds the server where it listens, asks it for `/ping`, and says by its exit code whether it
//! answered. A distroless image has no shell or curl to do that with.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use std::io::{Read, Write};
use std::net::TcpListener;
use std::process::Output;

use support::serve::{Opts, Serve, config_text, fusenet, set_mode};
use support::tls;

fn health(serve: &Serve) -> Output {
    fusenet(
        &["health", "--config", serve.config.to_str().unwrap()],
        None,
        &serve.scratch.root,
    )
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[tokio::test]
async fn a_running_server_is_healthy() {
    let serve = Serve::start("health-plain", Opts::default()).await;
    let output = health(&serve);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    assert!(
        stdout(&output).contains(&format!("the server at {} answered /ping", serve.addr)),
        "{}",
        stdout(&output)
    );
}

#[tokio::test]
async fn a_server_that_speaks_https_is_healthy_through_its_own_certificate() {
    let serve = Serve::start(
        "health-https",
        Opts {
            config: Some(config_text(&tls::files("fullchain.pem", "server-sec1.key"))),
            tls: true,
            ..Opts::default()
        },
    )
    .await;
    let output = health(&serve);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
}

#[tokio::test]
async fn a_server_under_a_url_base_is_asked_there() {
    let serve = Serve::start(
        "health-base",
        Opts {
            config: Some(config_text("url_base = \"/fusenet\"\n")),
            ..Opts::default()
        },
    )
    .await;
    let output = health(&serve);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
}

#[tokio::test]
async fn the_address_the_running_server_was_started_with_wins_over_the_file() {
    let serve = Serve::start(
        "health-listen-flag",
        Opts {
            config: Some("[web]\nlisten = \"127.0.0.1:9\"\n".to_owned()),
            ..Opts::default()
        },
    )
    .await;
    let output = health(&serve);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
}

#[tokio::test]
async fn a_server_that_is_not_running_is_unhealthy_and_the_message_says_where_it_looked() {
    let mut serve = Serve::start("health-stopped", Opts::default()).await;
    let addr = serve.addr;
    assert!(serve.stop().await.success());
    let output = health(&serve);
    assert_eq!(output.status.code(), Some(7), "{}", stdout(&output));
    assert!(
        stderr(&output).contains(&format!("no server answers at {addr}")),
        "{}",
        stderr(&output)
    );
}

#[test]
fn an_address_where_something_else_answers_503_is_unhealthy_and_the_message_says_so() {
    let scratch = support::Scratch::new("health-503");
    let other = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = other.local_addr().unwrap();
    let config = scratch.root.join("config.toml");
    std::fs::write(&config, format!("[web]\nlisten = \"{addr}\"\n")).unwrap();
    set_mode(&config, 0o600);
    let answering = std::thread::spawn(move || {
        let (mut stream, _) = other.accept().unwrap();
        let mut seen = [0u8; 512];
        let n = stream.read(&mut seen).unwrap();
        stream
            .write_all(b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
            .unwrap();
        String::from_utf8_lossy(&seen[..n]).into_owned()
    });
    let output = fusenet(
        &["health", "--config", config.to_str().unwrap()],
        None,
        &scratch.root,
    );
    assert_eq!(output.status.code(), Some(7), "{}", stdout(&output));
    assert!(
        stderr(&output).contains(&format!(
            "the server at {addr} answered /ping with HTTP 503"
        )),
        "{}",
        stderr(&output)
    );
    let request = answering.join().unwrap();
    assert!(request.starts_with("GET /ping HTTP/1.1\r\n"), "{request}");
}

#[test]
fn a_config_file_that_does_not_exist_is_a_config_error_and_is_not_made() {
    let scratch = support::Scratch::new("health-no-config");
    let config = scratch.root.join("absent/config.toml");
    let output = fusenet(
        &["health", "--config", config.to_str().unwrap()],
        None,
        &scratch.root,
    );
    assert_eq!(output.status.code(), Some(2), "{}", stdout(&output));
    assert!(
        stderr(&output).contains("absent/config.toml"),
        "{}",
        stderr(&output)
    );
    assert!(
        !config.exists() && !scratch.root.join("absent").exists(),
        "a health check made the config file"
    );
}
