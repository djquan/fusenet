//! `fusenet serve` as a real process: its first run, its data-directory lock, how it stops, and
//! how it reloads. The news server is a real `fusenet-testserver` on a real socket.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use std::net::TcpListener;
use std::time::Duration;

use fusenet_testserver::{Faults, ServerConfig, TestServer};
use rusqlite::Connection;
use support::serve::{Opts, Req, Serve, config_text, fusenet, mode_of};
use support::{PASSWORD, USER, files_source};

const PW: &str = "the ui password 1234";

async fn news_server() -> TestServer {
    TestServer::start(ServerConfig {
        credentials: Some((USER.into(), PASSWORD.into())),
        faults: Faults::default(),
        ..ServerConfig::new(files_source(&[("a.bin", 1000)], 500))
    })
    .await
    .unwrap()
}

/// The form the setup page posts, for the testserver as the news server.
fn setup_form<'a>(
    token: &'a str,
    news: &'a TestServer,
    port: &'a str,
    folders: (&'a str, &'a str),
    action: &'a str,
) -> Vec<(&'a str, String)> {
    let _ = port;
    vec![
        ("setup_token", token.to_owned()),
        ("password", PW.to_owned()),
        ("confirm", PW.to_owned()),
        ("server_host", "127.0.0.1".to_owned()),
        ("server_port", news.addr().port().to_string()),
        ("server_username", USER.to_owned()),
        ("server_password", PASSWORD.to_owned()),
        ("work_dir", folders.0.to_owned()),
        ("complete_dir", folders.1.to_owned()),
        ("action", action.to_owned()),
    ]
}

fn post_setup(form: &[(&str, String)]) -> Req {
    let fields: Vec<(&str, &str)> = form.iter().map(|(k, v)| (*k, v.as_str())).collect();
    Req::post("/setup").form(&fields)
}

/// A SABnzbd call with the full key, answered as JSON.
async fn sab(serve: &Serve, query: &str) -> support::json::Json {
    let key = serve.key("api_key");
    let response = serve
        .send(&Req::get(&format!("/api?{query}&apikey={key}")))
        .await;
    assert_eq!(response.status, 200, "{query}: {}", response.text());
    response.json()
}

fn names(list: &support::json::Json) -> Vec<&str> {
    list.arr().iter().map(|name| name.str()).collect()
}

fn meta(dir: &std::path::Path, key: &str) -> Option<Vec<u8>> {
    let conn = Connection::open(dir.join("fusenet.db")).unwrap();
    conn.query_row("SELECT value FROM meta WHERE key = ?1", [key], |row| {
        row.get(0)
    })
    .ok()
}

#[tokio::test]
async fn a_first_run_with_no_config_and_no_server_ends_with_the_engine_running_and_no_restart() {
    let news = news_server().await;
    let mut serve = Serve::start("first-run", Opts::default()).await;
    let pid = serve.pid();

    // The file was made, private, with its keys and the default categories.
    let data = serve.data_dir();
    assert_eq!(mode_of(&serve.config), 0o600);
    assert_eq!(mode_of(&data), 0o700);
    let text = std::fs::read_to_string(&serve.config).unwrap();
    assert!(
        text.contains(&format!("listen = \"{}\"", serve.addr)),
        "{text}"
    );
    for key in ["api_key", "nzb_key", "feed_key"] {
        assert_eq!(serve.key(key).len(), 32, "{key}");
    }
    let status = serve.status().await;
    let categories: Vec<&str> = status
        .get("categories")
        .arr()
        .iter()
        .map(|c| c.str())
        .collect();
    assert_eq!(categories, ["tv", "movies", "music"]);
    assert!(!status.get("engine").get("running").bool());
    assert!(!status.get("auth").get("password_set").bool());
    // A SABnzbd client sees the categories before there is a news server, and no server.
    assert_eq!(
        names(sab(&serve, "mode=get_cats").await.get("categories")),
        ["*", "tv", "movies", "music"]
    );
    let before = sab(&serve, "mode=fullstatus&skip_dashboard=1").await;
    assert!(before.get("status").get("servers").arr().is_empty());
    assert_eq!(before.get("status").get("pid").uint(), u64::from(pid));

    // Every UI route goes to /setup, and /setup sets nothing without the token.
    for path in ["/", "/queue", "/history", "/settings/general", "/login"] {
        let response = serve.get(path).await;
        assert_eq!(
            (response.status, response.header("location")),
            (303, Some("/setup")),
            "{path}"
        );
    }
    let token = serve.token().await;
    assert_eq!(token.len(), 32);
    let work = serve.scratch.root.join("downloads/incomplete");
    let complete = serve.scratch.root.join("downloads/complete");
    let folders = (work.to_str().unwrap(), complete.to_str().unwrap());
    let no_token = serve
        .send(&post_setup(&setup_form("", &news, "", folders, "save")))
        .await;
    assert_eq!(no_token.status, 403);
    let wrong = serve
        .send(&post_setup(&setup_form(
            "00000000000000000000000000000000",
            &news,
            "",
            folders,
            "save",
        )))
        .await;
    assert_eq!(wrong.status, 403);
    assert!(!serve.status().await.get("auth").get("password_set").bool());
    assert!(!work.exists(), "a refused setup made no folder");

    // Test reaches the news server with its login, and saves nothing.
    let before = news.stats().auth_successes;
    let tested = serve
        .send(&post_setup(&setup_form(&token, &news, "", folders, "test")))
        .await;
    assert_eq!(tested.status, 200, "{}", tested.text());
    assert!(
        tested.text().contains("Connected and logged in ("),
        "{}",
        tested.text()
    );
    assert!(news.stats().auth_successes > before);
    assert!(!serve.status().await.get("auth").get("password_set").bool());

    // With no login given, a server that wants one fails on the User name, and one that does not
    // is connected to, with no word of a login.
    let mut nameless = setup_form(&token, &news, "", folders, "test");
    for (name, value) in &mut nameless {
        if name.starts_with("server_user") || name.starts_with("server_pass") {
            value.clear();
        }
    }
    let wanted = "The server needs a user name and password.";
    let page = serve.send(&post_setup(&nameless)).await.text();
    assert!(
        page.contains(&format!(
            "<span class=\"field-error\" id=\"server_username-note\">{wanted}</span>"
        )),
        "{page}"
    );
    let piece = serve
        .send(&post_setup(&nameless).header("HX-Request", "true"))
        .await
        .text();
    assert!(
        piece.contains(wanted) && !piece.contains("Connected"),
        "{piece}"
    );
    let open = TestServer::start(ServerConfig::new(files_source(&[("a.bin", 1_000)], 1_000)))
        .await
        .unwrap();
    for (name, value) in &mut nameless {
        if *name == "server_port" {
            *value = open.addr().port().to_string();
        }
    }
    let page = serve.send(&post_setup(&nameless)).await.text();
    assert!(
        page.contains(">Connected (") && !page.contains("logged in"),
        "{page}"
    );

    // Save: the password, the server and the folders, and the engine with no restart.
    let saved = serve
        .send(&post_setup(&setup_form(&token, &news, "", folders, "save")))
        .await;
    assert_eq!(
        (saved.status, saved.header("location")),
        (303, Some("/")),
        "{}",
        saved.text()
    );
    let session = saved.session_cookie().expect("setup signs the user in");
    let cookie = saved.headers_named("set-cookie")[0];
    assert!(
        cookie.contains("HttpOnly")
            && cookie.contains("SameSite=Strict")
            && cookie.contains("Path=/")
    );
    assert!(!cookie.contains("Secure"));
    let home = serve.send(&Req::get("/").cookie(&session)).await;
    assert_eq!(home.status, 200);
    assert!(
        home.text().contains("<title>Queue - fusenet</title>"),
        "the home page is the Queue: {}",
        home.text()
    );
    assert!(work.is_dir() && complete.is_dir());

    let status = serve.status().await;
    assert_eq!(serve.pid(), pid, "no restart");
    assert!(status.get("engine").get("running").bool());
    assert_eq!(
        status.get("engine").get("servers").arr()[0].str(),
        "127.0.0.1"
    );
    assert!(status.get("auth").get("password_set").bool());
    let categories: Vec<&str> = status
        .get("categories")
        .arr()
        .iter()
        .map(|c| c.str())
        .collect();
    assert_eq!(categories, ["tv", "movies", "music"]);

    // The same through the SABnzbd API, which is how Sonarr sees it: the news server the form
    // named, the two folders, the categories, and the same process.
    let full = sab(&serve, "mode=fullstatus&skip_dashboard=1").await;
    let full = full.get("status");
    let servers = full.get("servers").arr();
    assert_eq!(servers.len(), 1, "{servers:?}");
    assert_eq!(servers[0].get("servername").str(), "127.0.0.1");
    assert!(servers[0].get("serveractive").bool());
    assert_eq!(full.get("downloaddir").str(), work.to_str().unwrap());
    assert_eq!(full.get("completedir").str(), complete.to_str().unwrap());
    assert_eq!(full.get("pid").uint(), u64::from(pid));
    assert_eq!(full.get("apikey").str(), serve.key("api_key"));
    assert_eq!(
        names(sab(&serve, "mode=get_cats").await.get("categories")),
        ["*", "tv", "movies", "music"]
    );
    let config = sab(&serve, "mode=get_config").await;
    let config = config.get("config");
    assert_eq!(config.get("servers").arr().len(), 1);
    assert_eq!(
        config.get("misc").get("complete_dir").str(),
        complete.to_str().unwrap()
    );
    assert_eq!(
        config.get("misc").get("download_dir").str(),
        work.to_str().unwrap()
    );

    // The setup page is gone, the token's hash with it, and the password is stored hashed.
    let after = serve.get("/setup").await;
    assert_eq!((after.status, after.header("location")), (303, Some("/")));
    assert_eq!(meta(&data, "setup_token_hash"), None);
    let config = std::fs::read_to_string(&serve.config).unwrap();
    assert!(
        config.contains("password_hash = \"pbkdf2-sha256$600000$"),
        "{config}"
    );
    assert!(!config.contains(PW), "the password is not in the file");
    assert!(config.contains(&format!("work_dir = \"{}\"", work.display())));
    assert!(config.contains(&format!("complete_dir = \"{}\"", complete.display())));
    assert_eq!(mode_of(&serve.config), 0o600);
    serve.stop().await;
}

#[tokio::test]
async fn a_restart_keeps_the_password_makes_no_new_token_and_does_not_bring_back_a_deleted_category()
 {
    let news = news_server().await;
    let mut serve = Serve::start("restart", Opts::default()).await;
    let token = serve.token().await;
    let folders = (
        serve.scratch.root.join("w").display().to_string(),
        serve.scratch.root.join("c").display().to_string(),
    );
    let saved = serve
        .send(&post_setup(&setup_form(
            &token,
            &news,
            "",
            (&folders.0, &folders.1),
            "save",
        )))
        .await;
    assert_eq!(saved.status, 303);
    assert!(serve.stop().await.success());

    // The user deletes the tv category by hand.
    let text = std::fs::read_to_string(&serve.config).unwrap();
    let without_tv = text.replacen(
        "[[category]]\nname = \"tv\"\ndir = \"tv\"\nnewznab = [5000]\n",
        "",
        1,
    );
    assert_ne!(text, without_tv);
    std::fs::write(&serve.config, without_tv).unwrap();

    serve.restart().await;
    assert!(
        !serve.stdout_text().contains("setup token"),
        "a password is set, so there is no token: {}",
        serve.stdout_text()
    );
    let status = serve.status().await;
    let categories: Vec<&str> = status
        .get("categories")
        .arr()
        .iter()
        .map(|c| c.str())
        .collect();
    assert_eq!(
        categories,
        ["movies", "music"],
        "a deleted category stays deleted"
    );
    assert!(
        status.get("engine").get("running").bool(),
        "the engine starts from the saved server"
    );
    assert!(!status.get("engine").get("restart_pending").bool());
    let login = serve.get("/").await;
    assert_eq!(
        (login.status, login.header("location")),
        (303, Some("/login"))
    );
    assert!(serve.stop().await.success());
}
#[tokio::test]
async fn the_config_path_rule_finds_the_file_by_the_environment_when_no_flag_is_given() {
    let scratch = support::Scratch::new("path-rule");
    let port = support::serve::reserve();
    let addr = port.addr;
    let xdg = scratch.root.join("xdg");
    let opts = Opts {
        no_config_flag: true,
        env: vec![("XDG_CONFIG_HOME".into(), xdg.display().to_string())],
        ..Opts::default()
    };
    let mut serve = Serve::spawn(scratch, addr, xdg.join("fusenet/config.toml"), opts);
    serve.wait_ready().await;
    assert!(
        xdg.join("fusenet/config.toml").is_file(),
        "the XDG default was made"
    );
    assert!(serve.stop().await.success());

    let scratch = support::Scratch::new("path-env");
    let port = support::serve::reserve();
    let addr = port.addr;
    let named = scratch.root.join("elsewhere/mine.toml");
    let opts = Opts {
        no_config_flag: true,
        env: vec![("FUSENET_CONFIG".into(), named.display().to_string())],
        ..Opts::default()
    };
    let mut serve = Serve::spawn(scratch, addr, named.clone(), opts);
    serve.wait_ready().await;
    assert!(named.is_file(), "FUSENET_CONFIG wins over the XDG default");
    assert!(serve.stop().await.success());
}

#[tokio::test]
async fn a_second_server_on_the_same_data_dir_exits_with_the_lock_message_and_the_first_serves_on()
{
    let first = Serve::start("lock", Opts::default()).await;
    let other = support::serve::reserve();
    let output = fusenet(
        &[
            "serve",
            "--config",
            first.config.to_str().unwrap(),
            "--listen",
            &other.addr.to_string(),
        ],
        None,
        &first.scratch.root,
    );
    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains(&format!(
            "another fusenet (pid {}) is using the data directory",
            first.pid()
        )),
        "{stderr}"
    );
    assert!(
        stderr.contains(first.data_dir().to_str().unwrap()),
        "{stderr}"
    );
    assert_eq!(first.get("/ping").await.status, 200);
}

#[tokio::test]
async fn a_listen_address_in_use_is_reported_and_nothing_was_seeded_before_it() {
    let scratch = support::Scratch::new("in-use");
    let taken = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = taken.local_addr().unwrap();
    let config = scratch.root.join("conf/config.toml");
    let mut serve = Serve::spawn(scratch, addr, config.clone(), Opts::default());
    let status = serve.exit_status().await;
    assert_eq!(status.code(), Some(7), "{}", serve.stderr_text());
    assert!(
        serve
            .stderr_text()
            .contains(&format!("cannot listen on {addr}")),
        "{}",
        serve.stderr_text()
    );
    let text = std::fs::read_to_string(&config).unwrap();
    assert!(
        !text.contains("[[category]]"),
        "the categories were not seeded: {text}"
    );
    assert_eq!(meta(config.parent().unwrap(), "categories_seeded"), None);
}

#[tokio::test]
async fn a_config_file_that_cannot_be_made_names_the_path_and_the_ways_to_choose_another() {
    let scratch = support::Scratch::new("no-config");
    let output = fusenet(
        &[
            "serve",
            "--config",
            "/proc/fusenet-test/conf/config.toml",
            "--listen",
            "127.0.0.1:7272",
        ],
        None,
        &scratch.root,
    );
    assert_eq!(output.status.code().map(|c| c != 0), Some(true));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("/proc/fusenet-test/conf/config.toml"),
        "{stderr}"
    );
    for way in ["--config", "FUSENET_CONFIG", "XDG_CONFIG_HOME"] {
        assert!(stderr.contains(way), "{way}: {stderr}");
    }
}

#[tokio::test]
async fn a_listen_flag_with_port_0_is_refused_in_the_words_the_file_is_refused_in_and_nothing_is_made()
 {
    let scratch = support::Scratch::new("listen-zero");
    let config = scratch.root.join("conf/config.toml");
    let flag = fusenet(
        &[
            "serve",
            "--config",
            config.to_str().unwrap(),
            "--listen",
            "127.0.0.1:0",
        ],
        None,
        &scratch.root,
    );
    assert_eq!(flag.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&flag.stderr).into_owned();
    assert!(stderr.contains("--listen <ADDRESS>"), "{stderr}");
    let rule =
        "`127.0.0.1:0` has port 0, which the system would answer with another port at every start";
    assert!(stderr.contains(rule), "{stderr}");
    assert!(
        !scratch.root.join("conf").exists(),
        "a first run made nothing: no config file, no data directory"
    );

    std::fs::create_dir_all(config.parent().unwrap()).unwrap();
    std::fs::write(&config, "[web]\nlisten = \"127.0.0.1:0\"\n").unwrap();
    let file = fusenet(
        &["serve", "--config", config.to_str().unwrap()],
        None,
        &scratch.root,
    );
    assert_eq!(file.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&file.stderr);
    assert!(
        stderr.contains("in [web], listen:") && stderr.contains(rule),
        "the file says the same: {stderr}"
    );
}

#[tokio::test]
async fn auth_external_with_no_trusted_proxy_does_not_start() {
    let scratch = support::Scratch::new("external-empty");
    let port = support::serve::reserve();
    let addr = port.addr;
    let config = scratch.root.join("config.toml");
    std::fs::write(
        &config,
        format!("[web]\nlisten = \"{addr}\"\nauth = \"external\"\nauth_header = \"Remote-User\"\n"),
    )
    .unwrap();
    support::serve::set_mode(&config, 0o600);
    let output = fusenet(
        &["serve", "--config", config.to_str().unwrap()],
        None,
        &scratch.root,
    );
    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("trusted_proxies"), "{stderr}");
    assert!(
        std::net::TcpStream::connect(addr).is_err(),
        "it never listened"
    );
}

#[tokio::test]
async fn sigterm_stops_gracefully_with_the_clean_exit_flag_and_a_kill_does_not() {
    let mut serve = Serve::start("graceful", Opts::default()).await;
    let data = serve.data_dir();
    assert_eq!(meta(&data, "clean_exit"), Some(b"0".to_vec()), "running");
    let status = serve.stop().await;
    assert_eq!(status.code(), Some(0));
    assert_eq!(meta(&data, "clean_exit"), Some(b"1".to_vec()));
    assert!(serve.log().contains("stopped"), "{}", serve.log());
    assert!(
        std::net::TcpStream::connect(serve.addr).is_err(),
        "the listener is closed"
    );

    // SIGINT is the same stop.
    serve.restart().await;
    assert_eq!(meta(&data, "clean_exit"), Some(b"0".to_vec()));
    serve.signal("INT");
    assert_eq!(serve.exit_status().await.code(), Some(0));
    assert_eq!(meta(&data, "clean_exit"), Some(b"1".to_vec()));

    // A kill leaves the flag at 0, and the next start says so.
    serve.restart().await;
    serve.kill().await;
    assert_eq!(meta(&data, "clean_exit"), Some(b"0".to_vec()));
    serve.restart().await;
    assert!(
        serve.log().contains("did not stop cleanly"),
        "{}",
        serve.log()
    );
}
#[tokio::test]
async fn sighup_and_the_reload_endpoint_take_up_a_hand_edit_and_refuse_an_invalid_one() {
    let mut serve = Serve::start(
        "reload",
        Opts {
            config: Some(config_text("")),
            ..Opts::default()
        },
    )
    .await;
    let status = serve.status().await;
    assert_eq!(status.get("auth").get("mode").str(), "required");

    // An edit by hand, then the endpoint.
    let text = std::fs::read_to_string(&serve.config).unwrap();
    std::fs::write(
        &serve.config,
        format!("{text}\n[[category]]\nname = \"by-hand\"\n"),
    )
    .unwrap();
    let reloaded = serve.reload().await;
    assert_eq!(reloaded.status, 200, "{}", reloaded.text());
    let names: Vec<String> = serve
        .status()
        .await
        .get("categories")
        .arr()
        .iter()
        .map(|c| c.str().to_owned())
        .collect();
    assert!(names.contains(&"by-hand".to_owned()), "{names:?}");

    // An invalid edit is refused with the reason, and the old settings keep running.
    std::fs::write(&serve.config, "[web]\nlisten = \"everywhere\"\n").unwrap();
    let refused = serve.reload().await;
    assert_eq!(refused.status, 422);
    assert!(refused.text().contains("listen"), "{}", refused.text());
    let names: Vec<String> = serve
        .status()
        .await
        .get("categories")
        .arr()
        .iter()
        .map(|c| c.str().to_owned())
        .collect();
    assert!(
        names.contains(&"by-hand".to_owned()),
        "the old settings stay"
    );

    // SIGHUP does the same as the endpoint.
    std::fs::write(
        &serve.config,
        format!("{text}\n[[category]]\nname = \"by-signal\"\n"),
    )
    .unwrap();
    serve.signal("HUP");
    let mut found = false;
    for _ in 0..100 {
        let names: Vec<String> = serve
            .status()
            .await
            .get("categories")
            .arr()
            .iter()
            .map(|c| c.str().to_owned())
            .collect();
        if names.contains(&"by-signal".to_owned()) {
            found = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(found, "SIGHUP reloaded: {}", serve.stderr_text());
    assert!(serve.stop().await.success());
}

#[tokio::test]
async fn the_reload_endpoint_needs_the_full_key_or_a_session() {
    let serve = Serve::start(
        "reload-auth",
        Opts {
            config: Some(config_text("")),
            ..Opts::default()
        },
    )
    .await;
    let none = serve.send(&Req::post("/native/v1/reload")).await;
    assert_eq!(none.status, 401);
    for key in ["nzb_key", "feed_key"] {
        let request = Req::post("/native/v1/reload").header("X-Api-Key", &serve.key(key));
        assert_eq!(serve.send(&request).await.status, 401, "{key}");
    }
    let wrong = serve
        .send(&Req::post("/native/v1/reload").header("X-Api-Key", "wrong"))
        .await;
    assert_eq!(wrong.status, 401);
    let method = serve
        .send(&Req::get("/native/v1/reload").header("X-Api-Key", &serve.key("api_key")))
        .await;
    assert_eq!(method.status, 405);
    let unknown = serve
        .send(&Req::get("/native/v1/nothing").header("X-Api-Key", &serve.key("api_key")))
        .await;
    assert_eq!(unknown.status, 404);
    let bearer = serve
        .send(
            &Req::post("/native/v1/reload")
                .header("Authorization", &format!("Bearer {}", serve.key("api_key"))),
        )
        .await;
    assert_eq!(bearer.status, 200);
}

#[tokio::test]
async fn the_setup_token_is_in_the_log_once_on_its_own_line_and_in_no_request_line() {
    let mut serve = Serve::start(
        "token-log",
        Opts {
            verbose: 1,
            ..Opts::default()
        },
    )
    .await;
    let token = serve.token().await;
    // A caller who puts the token where a request is logged: the name rule blanks it.
    let leaked = serve.get(&format!("/setup?setup_token={token}")).await;
    assert_eq!(leaked.status, 200);
    let news = news_server().await;
    let folders = (
        serve.scratch.root.join("w").display().to_string(),
        serve.scratch.root.join("c").display().to_string(),
    );
    let wrong = serve
        .send(&post_setup(&setup_form(
            "ffffffffffffffffffffffffffffffff",
            &news,
            "",
            (&folders.0, &folders.1),
            "save",
        )))
        .await;
    assert_eq!(wrong.status, 403);
    let log = serve.log();
    let lines: Vec<&str> = log.lines().filter(|line| line.contains(&token)).collect();
    assert_eq!(lines, [format!("fusenet: setup token: {token}")], "{log}");
    assert!(
        log.contains("setup_token=***"),
        "the request line is there, blanked: {log}"
    );
    let stdout_hits = serve.stdout_text().matches(&token).count();
    assert_eq!(stdout_hits, 1, "once on stdout");
    assert!(!serve.stderr_text().contains(&token));
    serve.stop().await;
}

#[tokio::test]
async fn the_data_directory_is_private() {
    let mut serve = Serve::start("modes", Opts::default()).await;
    let data = serve.data_dir();
    assert_eq!(mode_of(&data), 0o700);
    for file in [
        "config.toml",
        "fusenet.db",
        "fusenet.lock",
        "fusenet.running",
        "logs/fusenet.log",
    ] {
        assert_eq!(mode_of(&data.join(file)), 0o600, "{file}");
    }
    for dir in ["logs", "nzb", "nzb/tmp"] {
        assert_eq!(mode_of(&data.join(dir)), 0o700, "{dir}");
    }
    for extra in ["fusenet.db-wal", "fusenet.db-shm"] {
        if data.join(extra).exists() {
            assert_eq!(mode_of(&data.join(extra)), 0o600, "{extra}");
        }
    }
    serve.stop().await;
}

const MASK: &str = "**********";

/// The `<input>` of the page named `name`, as its tag.
fn input_tag<'a>(page: &'a str, name: &str) -> &'a str {
    let at = page
        .find(&format!("name=\"{name}\""))
        .unwrap_or_else(|| panic!("no field {name}"));
    let start = page[..at].rfind('<').unwrap();
    let rest = &page[start..];
    &rest[..rest.find('>').unwrap()]
}

/// The message under the field with this id.
fn error_of(page: &str, id: &str) -> Option<String> {
    let marker = format!("<span class=\"field-error\" id=\"{id}-note\">");
    let rest = page.split(&marker).nth(1)?;
    Some(rest.split("</span>").next().unwrap().to_owned())
}

#[tokio::test]
async fn the_first_run_page_says_which_password_is_which_and_leaves_the_port_and_the_connections_to_say_what_they_mean()
 {
    let serve = Serve::start("first-run-words", Opts::default()).await;
    let page = serve.get("/setup").await.text();
    assert!(page.contains("Password for fusenet"), "{page}");
    assert!(page.contains("News server password"), "{page}");
    assert!(!page.contains("Optional."), "{page}");
    assert!(!page.contains("config file"), "{page}");
    assert!(
        input_tag(&page, "server_port").contains("value=\"\"")
            && !input_tag(&page, "server_port").contains("placeholder=\"563\""),
        "the port starts empty: {page}"
    );
    assert!(page.contains("Empty: 563 with TLS, 119 without"), "{page}");
    assert!(
        input_tag(&page, "server_connections").contains("value=\"10\""),
        "{page}"
    );
}

#[tokio::test]
async fn a_refused_first_run_keeps_the_token_names_every_mistake_on_its_field_and_keeps_what_was_typed()
 {
    let news = news_server().await;
    let serve = Serve::start("first-run-refused", Opts::default()).await;
    let token = serve.token().await;
    let work = serve.scratch.root.join("downloads/incomplete");
    let complete = serve.scratch.root.join("downloads/complete");
    let folders = (work.to_str().unwrap(), complete.to_str().unwrap());
    let with = |changes: &[(&'static str, &str)]| {
        let mut form = setup_form(&token, &news, "", folders, "save");
        form.push(("server_connections", "8".to_owned()));
        for (name, value) in changes {
            form.retain(|(key, _)| key != name);
            form.push((name, (*value).to_owned()));
        }
        form
    };

    let no_stash = serve
        .send(&post_setup(&with(&[("server_password", MASK)])))
        .await;
    assert_eq!(no_stash.status, 400);
    assert_eq!(
        error_of(&no_stash.text(), "server_password").as_deref(),
        Some("Type the news server&#39;s password again."),
        "a mask with nothing behind it"
    );

    let refused = serve
        .send(&post_setup(&with(&[
            ("password", "short"),
            ("confirm", "different"),
        ])))
        .await;
    assert_eq!(refused.status, 400);
    let page = refused.text();
    assert!(
        input_tag(&page, "setup_token").contains(&format!("value=\"{token}\"")),
        "the token, which was right, is not asked for again: {page}"
    );
    assert!(error_of(&page, "password").unwrap().contains("at least 8"));
    assert!(error_of(&page, "confirm").unwrap().contains("not the same"));
    for field in ["password", "confirm"] {
        assert!(
            input_tag(&page, field).contains("aria-invalid=\"true\""),
            "{field}"
        );
    }
    assert_eq!(
        page.matches("autofocus").count(),
        1,
        "the cursor goes to the first field at fault"
    );
    assert!(input_tag(&page, "password").contains("autofocus"));
    for (field, typed) in [
        ("password", "short"),
        ("confirm", "different"),
        ("server_password", PASSWORD),
    ] {
        assert!(
            input_tag(&page, field).contains(&format!("value=\"{typed}\"")),
            "{field} is still typed in: {page}"
        );
    }
    assert_eq!(refused.header("cache-control"), Some("no-store"));
    let fresh = serve.get("/setup").await.text();
    assert!(!fresh.contains(token.as_str()));
    for secret in [PASSWORD, "different"] {
        assert!(!fresh.contains(secret), "only the refused answer has it");
        assert!(!serve.log().contains(secret), "no log has it");
    }

    // Test, with no script, is no refusal: its page has the mask, which the next save reads.
    let mut tested = with(&[("password", "short")]);
    tested.retain(|(name, _)| *name != "action");
    tested.push(("action", "test".to_owned()));
    let tested = serve.send(&post_setup(&tested)).await;
    assert_eq!(tested.status, 200);
    let page = tested.text();
    assert!(
        input_tag(&page, "server_password").contains(&format!("value=\"{MASK}\"")),
        "{page}"
    );
    assert!(
        !page.contains(PASSWORD) && !page.contains("short"),
        "{page}"
    );

    let saved = serve
        .send(&post_setup(&with(&[("server_password", MASK)])))
        .await;
    assert_eq!(saved.status, 303, "{}", saved.text());
    let config = std::fs::read_to_string(&serve.config).unwrap();
    assert!(
        config.contains(&format!("password = \"{PASSWORD}\""))
            && config.contains("connections = 8"),
        "the password the mask stood for, and the connections: {config}"
    );
    let header = config
        .find("# fusenet's settings.")
        .expect("the header comment");
    assert!(
        header < config.find("work_dir").unwrap(),
        "the folders are written under the header of the file: {config}"
    );
}
