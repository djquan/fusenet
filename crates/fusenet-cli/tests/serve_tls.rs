//! `fusenet serve` with its own HTTPS (`tls_cert_file` and `tls_key_file` under `[web]`), through
//! the real binary: what it serves, what it refuses to start on, and what still reaches it.
//! The certificates are `fixtures/web/tls`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use std::path::Path;
use std::time::Duration;

use support::serve::{Opts, Req, Serve, config_text, fusenet, mode_of, set_mode};
use support::tls;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const PASSWORD: &str = "a good password 42";

fn https(files: &str) -> Opts {
    Opts {
        config: Some(config_text(files)),
        tls: true,
        ..Opts::default()
    }
}

/// Runs `fusenet serve` with `config_text(extra)` to its end, which it reaches only by refusing
/// to start, and returns its exit code and what it said. `after` looks at the scratch directory
/// before it is removed.
fn refused(name: &str, extra: &str, after: impl FnOnce(&Path)) -> (Option<i32>, String) {
    let scratch = support::Scratch::new(name);
    let port = support::serve::reserve();
    let config = scratch.root.join("conf/config.toml");
    std::fs::create_dir_all(config.parent().unwrap()).unwrap();
    std::fs::write(
        &config,
        config_text(extra).replace("{listen}", &port.addr.to_string()),
    )
    .unwrap();
    set_mode(&config, 0o600);
    let output = fusenet(
        &[
            "serve",
            "--config",
            config.to_str().unwrap(),
            "--listen",
            &port.addr.to_string(),
        ],
        None,
        &scratch.root,
    );
    after(&scratch.root);
    (
        output.status.code(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

#[tokio::test]
async fn a_server_with_a_certificate_and_a_key_speaks_https_with_the_chain_in_the_file() {
    for (cert, key, chain) in [
        ("server.pem", "server.key", 1),
        ("fullchain.pem", "server-sec1.key", 2),
    ] {
        let mut serve = Serve::start("https-chain", https(&tls::files(cert, key))).await;
        let ping = serve.get("/ping").await;
        assert_eq!(ping.status, 200, "{cert} with {key}: {}", ping.text());
        assert_eq!(tls::chain_length(serve.addr).await, chain, "{cert}");
        let queue = serve
            .send(&Req::get(&format!(
                "/api?mode=queue&output=json&apikey={}",
                serve.key("api_key")
            )))
            .await;
        assert_eq!(queue.status, 200, "the API answers over HTTPS too");
        assert!(serve.stop().await.success());
    }
}

#[tokio::test]
async fn a_browser_that_offers_h2_first_is_answered_in_http_1_1() {
    let serve = Serve::start("https-alpn", https(&tls::files("server.pem", "server.key"))).await;
    assert_eq!(
        tls::negotiated(serve.addr).await.as_deref(),
        Some(b"http/1.1".as_slice())
    );
}

#[tokio::test]
async fn a_plain_http_request_to_the_https_port_is_not_answered_in_http_and_the_server_goes_on() {
    let serve = Serve::start(
        "https-plain",
        https(&tls::files("server.pem", "server.key")),
    )
    .await;
    let mut stream = support::serve::connect(serve.addr, None).await;
    stream
        .write_all(b"GET /ping HTTP/1.1\r\nHost: localhost\r\n\r\n")
        .await
        .unwrap();
    let mut answer = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(5), stream.read_to_end(&mut answer)).await;
    assert!(
        !answer.starts_with(b"HTTP/"),
        "an HTTP answer to a cleartext request: {:?}",
        String::from_utf8_lossy(&answer)
    );
    assert_eq!(serve.get("/ping").await.status, 200);
}

#[tokio::test]
async fn the_session_cookie_over_https_is_secure_and_over_http_it_is_not() {
    let login = |origin: String| {
        Req::post("/login")
            .header("Origin", &origin)
            .form(&[("password", PASSWORD)])
    };
    let secure = Serve::start(
        "https-cookie",
        Opts {
            password: Some(PASSWORD),
            ..https(&tls::files("server.pem", "server.key"))
        },
    )
    .await;
    let answer = secure
        .send(&login(format!("https://{}", secure.addr)))
        .await;
    assert_eq!(answer.status, 303, "{}", answer.text());
    let cookie = answer.headers_named("set-cookie").join("\n");
    assert!(
        cookie.contains("fusenet_session=") && cookie.ends_with("; Secure"),
        "{cookie}"
    );

    let plain = Serve::start(
        "http-cookie",
        Opts {
            config: Some(config_text("")),
            password: Some(PASSWORD),
            ..Opts::default()
        },
    )
    .await;
    let answer = plain.send(&login(format!("http://{}", plain.addr))).await;
    let cookie = answer.headers_named("set-cookie").join("\n");
    assert!(
        cookie.contains("fusenet_session=") && !cookie.contains("Secure"),
        "{cookie}"
    );
}

#[tokio::test]
async fn the_first_run_line_names_an_https_address() {
    let serve = Serve::start(
        "https-first-run",
        https(&tls::files("server.pem", "server.key")),
    )
    .await;
    let line = serve
        .stdout_line("the first-run line", |line| {
            line.contains("first run").then(|| line.to_owned())
        })
        .await;
    assert!(
        line.contains(&format!("Open https://{}/setup", serve.addr)),
        "{line}"
    );
}

#[tokio::test]
async fn fusenet_auth_reaches_a_server_that_speaks_https() {
    let mut serve = Serve::start(
        "https-auth",
        Opts {
            password: Some(PASSWORD),
            ..https(&tls::files("fullchain.pem", "server-sec1.key"))
        },
    )
    .await;
    let output = fusenet(
        &[
            "auth",
            "set-password",
            "--config",
            serve.config.to_str().unwrap(),
        ],
        Some("a brand new password\n"),
        &serve.scratch.root,
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stderr}");
    assert!(stderr.contains("the running server reloaded"), "{stderr}");
    let login = |password: &str| {
        Req::post("/login")
            .header("Origin", &format!("https://{}", serve.addr))
            .form(&[("password", password)])
    };
    assert_eq!(serve.send(&login(PASSWORD)).await.status, 401);
    assert_eq!(serve.send(&login("a brand new password")).await.status, 303);
    assert!(serve.stop().await.success());
}

#[tokio::test]
async fn the_files_are_found_relative_to_the_config_file() {
    let scratch = support::Scratch::new("https-relative");
    let folder = scratch.root.join("conf/certs");
    std::fs::create_dir_all(&folder).unwrap();
    for (name, to) in [("server.pem", "cert.pem"), ("server.key", "key.pem")] {
        std::fs::copy(tls::fixture(name), folder.join(to)).unwrap();
    }
    set_mode(&folder.join("key.pem"), 0o600);
    let port = support::serve::reserve();
    let addr = port.addr;
    let config = scratch.root.join("conf/config.toml");
    std::fs::write(
        &config,
        config_text("tls_cert_file = \"certs/cert.pem\"\ntls_key_file = \"certs/key.pem\"\n")
            .replace("{listen}", &addr.to_string()),
    )
    .unwrap();
    set_mode(&config, 0o600);
    let opts = Opts {
        tls: true,
        ..Opts::default()
    };
    let mut serve = Serve::spawn(scratch, addr, config, opts);
    serve.wait_ready().await;
    assert!(serve.stop().await.success());
}

#[tokio::test]
async fn a_key_that_others_can_read_earns_a_warning_and_one_that_they_cannot_does_not() {
    for (mode, warned) in [(0o644, true), (0o600, false)] {
        let scratch = support::Scratch::new("https-modes");
        let port = support::serve::reserve();
        let addr = port.addr;
        let folder = scratch.root.join("conf");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::copy(tls::fixture("server.pem"), folder.join("cert.pem")).unwrap();
        std::fs::copy(tls::fixture("server.key"), folder.join("key.pem")).unwrap();
        set_mode(&folder.join("key.pem"), mode);
        assert_eq!(mode_of(&folder.join("key.pem")), mode);
        let config = folder.join("config.toml");
        std::fs::write(
            &config,
            config_text("tls_cert_file = \"cert.pem\"\ntls_key_file = \"key.pem\"\n")
                .replace("{listen}", &addr.to_string()),
        )
        .unwrap();
        set_mode(&config, 0o600);
        let opts = Opts {
            tls: true,
            ..Opts::default()
        };
        let mut serve = Serve::spawn(scratch, addr, config, opts);
        serve.wait_ready().await;
        let said = serve.stderr_text().contains("tls_key_file")
            && serve.stderr_text().contains("other users can read it");
        assert_eq!(said, warned, "mode {mode:o}: {}", serve.stderr_text());
        assert!(serve.stop().await.success());
    }
}

#[test]
fn a_certificate_without_a_key_or_a_key_without_a_certificate_is_refused_naming_both_keys() {
    for extra in [
        format!(
            "tls_cert_file = \"{}\"\n",
            tls::fixture("server.pem").display()
        ),
        format!(
            "tls_key_file = \"{}\"\n",
            tls::fixture("server.key").display()
        ),
    ] {
        let (code, stderr) = refused("https-half", &extra, |_| {});
        assert_eq!(code, Some(2), "{stderr}");
        assert!(
            stderr.contains("`tls_cert_file`")
                && stderr.contains("`tls_key_file`")
                && stderr.contains("needs both"),
            "{stderr}"
        );
    }
}

#[test]
fn a_file_that_is_missing_or_is_no_pem_is_refused_naming_the_key_and_the_path() {
    let cert = tls::fixture("server.pem");
    let key = tls::fixture("server.key");
    let cases: [(&str, String, &str, &str); 4] = [
        (
            "a missing certificate",
            format!(
                "tls_cert_file = \"/nonexistent/cert.pem\"\ntls_key_file = \"{}\"\n",
                key.display()
            ),
            "cannot read `tls_cert_file` /nonexistent/cert.pem",
            "No such file",
        ),
        (
            "a missing key",
            format!(
                "tls_cert_file = \"{}\"\ntls_key_file = \"/nonexistent/key.pem\"\n",
                cert.display()
            ),
            "cannot read `tls_key_file` /nonexistent/key.pem",
            "No such file",
        ),
        (
            "text where the certificate should be",
            format!(
                "tls_cert_file = \"{}\"\ntls_key_file = \"{}\"\n",
                key.display(),
                key.display()
            ),
            "`tls_cert_file`",
            "holds no certificate",
        ),
        (
            "a certificate where the key should be",
            format!(
                "tls_cert_file = \"{}\"\ntls_key_file = \"{}\"\n",
                cert.display(),
                cert.display()
            ),
            "`tls_key_file`",
            "holds no private key",
        ),
    ];
    for (what, extra, first, second) in cases {
        let (code, stderr) = refused("https-bad-file", &extra, |_| {});
        assert_eq!(code, Some(2), "{what}: {stderr}");
        assert!(
            stderr.contains(first) && stderr.contains(second),
            "{what}: {stderr}"
        );
    }
}

#[test]
fn a_key_that_belongs_to_another_certificate_is_refused_and_nothing_listens() {
    let extra = tls::files("server.pem", "other.key");
    let (code, stderr) = refused("https-mismatch", &extra, |_| {});
    assert_eq!(code, Some(2), "{stderr}");
    assert!(
        stderr.contains("does not match") && stderr.contains("other.key"),
        "{stderr}"
    );
}

#[test]
fn a_refused_certificate_leaves_the_data_directory_unlocked_and_the_database_unmade() {
    let extra = tls::files("server.pem", "other.key");
    let (code, stderr) = refused("https-before-store", &extra, |root| {
        assert!(
            !root.join("conf/fusenet.db").exists(),
            "the database was made before the certificate was checked"
        );
    });
    assert_eq!(code, Some(2), "{stderr}");
    assert!(stderr.contains("does not match"), "{stderr}");
}
