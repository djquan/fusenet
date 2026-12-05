//! The small reads of Prowlarr's Tier 2 against the running binary: the meta row `GET /api`,
//! `GET /ping`, `GET /api/v1/system/status` and `GET /api/v1/tag` (M9 of
//! `docs/web-server/plan.md`, "Prowlarr API tiers" and its "Tier 2 shapes"). Each answer is held
//! to the field list of `fusenet-server/tests/shapes/prowlarr-v1.toml`, and the endpoints that
//! Prowlarr has and fusenet does not build are 404.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};
use support::prowlarr::{assert_shape, epoch, get, json_of, post, read};
use support::serve::{Opts, Req, Serve, config_text};

fn now() -> i64 {
    i64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs(),
    )
    .unwrap()
}

async fn bare(name: &str) -> Serve {
    Serve::start(name, Opts::default()).await
}

mod meta {
    use super::*;

    #[tokio::test]
    async fn gives_the_current_api_version_and_none_deprecated() {
        let serve = bare("prowlarr-meta").await;
        let key = serve.key("api_key");
        let response = serve
            .send(&Req::get("/api").header("X-Api-Key", &key))
            .await;
        let body = json_of(&response);
        assert_eq!(body, json!({"current": "v1", "deprecated": []}));
        assert_shape("GET", "/api", &body);
        let bearer = serve
            .send(&Req::get("/api").header("Authorization", &format!("Bearer {key}")))
            .await;
        assert_eq!(json_of(&bearer), body);
        let slash = serve
            .send(&Req::get("/api/").header("X-Api-Key", &key))
            .await;
        assert_eq!(json_of(&slash), body);
    }

    #[tokio::test]
    async fn is_for_the_full_key_alone() {
        let serve = bare("prowlarr-meta-keys").await;
        for key in [
            None,
            Some("wrong".to_owned()),
            Some(serve.key("feed_key")),
            Some(serve.key("nzb_key")),
        ] {
            let mut request = Req::get("/api");
            if let Some(key) = &key {
                request = request.header("X-Api-Key", key);
            }
            let response = serve.send(&request).await;
            assert_eq!(response.status, 401, "{key:?}: {}", response.text());
            assert!(response.body.is_empty(), "{key:?}");
        }
    }

    #[tokio::test]
    async fn is_a_read_and_takes_no_post() {
        let serve = bare("prowlarr-meta-post").await;
        let response = post(&serve, "/api").await;
        assert_eq!(response.status, 405, "{}", response.text());
        assert_eq!(response.header("allow"), Some("GET, HEAD"));
    }
}

mod ping {
    use super::*;

    #[tokio::test]
    async fn answers_ok_with_no_key() {
        let serve = bare("prowlarr-ping").await;
        let body = json_of(&serve.get("/ping").await);
        assert_eq!(body, json!({"status": "OK"}));
        assert_shape("GET", "/ping", &body);
    }
}

mod status {
    use super::*;

    #[tokio::test]
    async fn says_what_fusenet_is_and_where() {
        let before = now();
        let serve = bare("prowlarr-status").await;
        let status = read(&serve, "/api/v1/system/status").await;
        let after = now();
        assert_eq!(status["appName"], "fusenet");
        assert_eq!(status["instanceName"], "fusenet");
        assert_eq!(status["version"], env!("CARGO_PKG_VERSION"));
        assert_eq!(status["urlBase"], "");
        assert_eq!(status["isLinux"], cfg!(target_os = "linux"));
        assert_eq!(status["isOsx"], cfg!(target_os = "macos"));
        assert_eq!(status["isWindows"], cfg!(target_os = "windows"));
        assert_eq!(status["isDocker"], Path::new("/.dockerenv").exists());
        assert_eq!(status["isNetCore"], false);
        assert_eq!(status["databaseType"], "sqLite");
        assert_eq!(status["databaseVersion"], rusqlite::version());
        assert_eq!(status["mode"], "console");
        let started = epoch(status["startTime"].as_str().unwrap());
        assert!(
            (before - 1..=after + 1).contains(&started),
            "started at {started}, the test ran from {before} to {after}"
        );
    }

    #[tokio::test]
    async fn names_the_system_it_runs_on() {
        if !cfg!(target_os = "linux") {
            return;
        }
        let serve = bare("prowlarr-status-os").await;
        let status = read(&serve, "/api/v1/system/status").await;
        let release = std::fs::read_to_string("/etc/os-release").unwrap_or_default();
        let id = release
            .lines()
            .find_map(|line| line.strip_prefix("ID="))
            .map(|id| id.trim().trim_matches('"').to_owned())
            .unwrap_or_else(|| "linux".to_owned());
        assert_eq!(status["osName"], id.as_str());
        assert_ne!(status["osName"], "");
    }

    #[tokio::test]
    async fn start_time_is_the_start_of_the_process_and_does_not_move() {
        let serve = bare("prowlarr-status-start").await;
        let first = read(&serve, "/api/v1/system/status").await["startTime"].clone();
        tokio::time::sleep(std::time::Duration::from_millis(1200)).await;
        let second = read(&serve, "/api/v1/system/status").await["startTime"].clone();
        assert_eq!(first, second);
    }

    #[tokio::test]
    async fn url_base_is_the_one_in_the_settings() {
        let serve = Serve::start(
            "prowlarr-status-base",
            Opts {
                config: Some(config_text("url_base = \"/fusenet\"\n")),
                ..Opts::default()
            },
        )
        .await;
        let with_base = json_of(&get(&serve, "/fusenet/api/v1/system/status").await);
        assert_shape("GET", "/api/v1/system/status", &with_base);
        assert_eq!(with_base["urlBase"], "/fusenet");
        let without = read(&serve, "/api/v1/system/status").await;
        assert_eq!(
            without["urlBase"], "/fusenet",
            "a proxy that strips the base"
        );
    }

    #[tokio::test]
    async fn authentication_is_none_until_a_password_is_set_forms_after_and_external_for_a_proxy() {
        let first_run = bare("prowlarr-status-auth-none").await;
        let status = read(&first_run, "/api/v1/system/status").await;
        assert_eq!(status["authentication"], "none");
        let with_password = Serve::start(
            "prowlarr-status-auth-forms",
            Opts {
                config: Some(config_text("")),
                password: Some("a good password 42"),
                ..Opts::default()
            },
        )
        .await;
        let status = read(&with_password, "/api/v1/system/status").await;
        assert_eq!(status["authentication"], "forms");
        let external = Serve::start(
            "prowlarr-status-auth-external",
            Opts {
                config: Some(config_text(
                    "auth = \"external\"\nauth_header = \"Remote-User\"\ntrusted_proxies = [\"127.0.0.5\"]\n",
                )),
                password: Some("a good password 42"),
                ..Opts::default()
            },
        )
        .await;
        let status = read(&external, "/api/v1/system/status").await;
        assert_eq!(status["authentication"], "external");
    }

    #[tokio::test]
    async fn holds_no_secret() {
        let serve = bare("prowlarr-status-secrets").await;
        let response = get(&serve, "/api/v1/system/status").await;
        json_of(&response);
        let everything = response.everything();
        for name in ["api_key", "feed_key", "nzb_key"] {
            assert!(!everything.contains(&serve.key(name)), "{name}");
        }
    }
}

mod tag {
    use super::*;

    #[tokio::test]
    async fn is_an_empty_list_because_fusenet_has_no_tags() {
        let serve = bare("prowlarr-tag").await;
        let tags = read(&serve, "/api/v1/tag").await;
        assert_eq!(tags, json!([]));
    }
}

/// The endpoints this file covers.
const READS: [&str; 2] = ["/api/v1/system/status", "/api/v1/tag"];

#[tokio::test]
async fn an_endpoint_answers_the_full_key_alone_and_takes_a_get_alone() {
    let serve = bare("prowlarr-system-access").await;
    for path in READS {
        for key in [
            None,
            Some("wrong".to_owned()),
            Some(serve.key("feed_key")),
            Some(serve.key("nzb_key")),
        ] {
            let mut request = Req::get(path);
            if let Some(key) = &key {
                request = request.header("X-Api-Key", key);
            }
            let response = serve.send(&request).await;
            assert_eq!(response.status, 401, "{path} {key:?}");
            assert!(response.body.is_empty(), "{path} {key:?}");
        }
        let full = serve.key("api_key");
        let in_query = serve.get(&format!("{path}?apikey={full}")).await;
        assert_eq!(in_query.status, 200, "{path}: {}", in_query.text());
        let posted = post(&serve, path).await;
        assert_eq!(posted.status, 405, "{path}: {}", posted.text());
        assert_eq!(posted.header("allow"), Some("GET, HEAD"), "{path}");
        let body: Value = serde_json::from_slice(&posted.body).unwrap();
        assert!(body["message"].as_str().is_some_and(|m| !m.is_empty()));
    }
}

#[tokio::test]
async fn what_prowlarr_has_and_fusenet_does_not_build_is_404() {
    let serve = bare("prowlarr-system-tier3").await;
    for path in [
        "/api/v1/system/backup",
        "/api/v1/applications",
        "/api/v1/notification",
        "/api/v1/downloadclient",
        "/api/v1/config/host",
        "/api/v1/command",
        "/api/v1/log",
        "/api/v1/update",
        "/api/v1/system/task",
        "/api/v1/nonsense",
    ] {
        let response = get(&serve, path).await;
        assert_eq!(response.status, 404, "{path}: {}", response.text());
    }
}
