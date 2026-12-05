//! `config&name=set_apikey` and `set_nzbkey` against the running binary: who may ask, that the
//! answer is a key that opens the API and the old one does not, where the key is written, that
//! every session ends, what happens to a key that an environment variable or a file holds, that the
//! key never reaches the log, and that thirty rotations at once leave one working key.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use support::json::Json;
use support::serve::{Opts, Req, Resp, Serve, config_text, fusenet};

const PASSWORD: &str = "a good password 42";
const PINNED: &str = r#"{"status":false,"error":"the key is set by an environment variable or a file, so it was not changed"}"#;
const ENV_KEY: &str = "0123456789abcdef0123456789abcdef";

/// A settings file with comments of every kind, so a rotation is seen to keep them.
const COMMENTED: &str =
    "# my notes, kept\n[web]\nlisten = \"{listen}\"   # the address\n\n# keys come after\n";

async fn start_with(name: &str, config: &str, verbose: u8, password: bool) -> Serve {
    Serve::start(
        name,
        Opts {
            config: Some(config.to_owned()),
            verbose,
            password: password.then_some(PASSWORD),
            ..Opts::default()
        },
    )
    .await
}

/// A call of the SABnzbd API with `key`.
async fn call(serve: &Serve, query: &str, key: &str) -> Resp {
    serve
        .get(&format!("/api?{query}&apikey={key}&output=json"))
        .await
}

async fn opens(serve: &Serve, key: &str) -> bool {
    let response = call(serve, "mode=queue", key).await;
    match response.status {
        200 => true,
        403 => false,
        other => panic!("{other}: {}", response.text()),
    }
}

/// The key a successful rotation answered, under `name`.
fn rotated(response: &Resp, name: &str) -> String {
    assert_eq!(response.status, 200, "{}", response.text());
    assert_eq!(
        response.header("content-type"),
        Some("application/json;charset=UTF-8")
    );
    let json: Json = response.json();
    let key = json.get(name).str().to_owned();
    assert_eq!(
        response.text(),
        format!("{{\"{name}\":\"{key}\"}}"),
        "nothing else is in the answer"
    );
    assert_eq!(key.len(), 32, "{key}");
    assert!(
        key.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    );
    key
}

fn login(serve: &Serve) -> Req {
    Req::post("/login")
        .header("Origin", &format!("http://{}", serve.addr))
        .form(&[("password", PASSWORD)])
}

fn is_login_redirect(response: &Resp) -> bool {
    response.status == 303 && response.header("location") == Some("/login")
}

fn all_keys(serve: &Serve) -> [String; 3] {
    ["api_key", "nzb_key", "feed_key"].map(|name| serve.key(name))
}

mod who_may_rotate {
    use super::*;

    #[tokio::test]
    async fn the_nzb_key_the_feed_key_and_no_key_are_told_403_and_nothing_changes() {
        let serve = start_with("keys-refused", &config_text(""), 0, false).await;
        let (full, nzb, feed) = (
            serve.key("api_key"),
            serve.key("nzb_key"),
            serve.key("feed_key"),
        );
        let before = std::fs::read_to_string(&serve.config).unwrap();
        for name in ["set_apikey", "set_nzbkey"] {
            let query = format!("mode=config&name={name}");
            for (key, body) in [
                (nzb.as_str(), "API Key Incorrect"),
                (feed.as_str(), "API Key Incorrect"),
                ("wrong", "API Key Incorrect"),
            ] {
                let response = call(&serve, &query, key).await;
                assert_eq!(
                    (response.status, response.text().as_str()),
                    (403, body),
                    "{name} with {key}"
                );
                assert_eq!(
                    response.header("content-type"),
                    Some("text/html;charset=utf-8")
                );
            }
            let none = serve.get(&format!("/api?{query}&output=json")).await;
            assert_eq!(
                (none.status, none.text().as_str()),
                (403, "API Key Required")
            );
        }
        assert_eq!(std::fs::read_to_string(&serve.config).unwrap(), before);
        assert_eq!(serve.key("api_key"), full);
        assert!(opens(&serve, &full).await, "the full key still opens");
        assert!(!serve.config.with_file_name("secrets.toml").exists());
    }

    #[tokio::test]
    async fn the_feed_key_cannot_be_rotated_by_name_and_the_header_forms_work_for_the_full_key() {
        let serve = start_with("keys-forms", &config_text(""), 0, false).await;
        let (full, feed) = (serve.key("api_key"), serve.key("feed_key"));
        let unknown = call(&serve, "mode=config&name=set_feedkey", &full).await;
        assert_eq!(
            unknown.text(),
            r#"{"status":false,"error":"not implemented"}"#
        );
        serve.forget_keys();
        assert_eq!(
            serve.key("feed_key"),
            feed,
            "there is no mode that rotates it"
        );

        // The full key rotates through a header and a form body, as a client sends it.
        let by_header = serve
            .send(
                &Req::get("/api?mode=config&name=set_nzbkey&output=json")
                    .header("X-Api-Key", &full),
            )
            .await;
        let nzb = rotated(&by_header, "nzbkey");
        let by_form = serve
            .send(&Req::post("/api").form(&[
                ("mode", "config"),
                ("name", "set_apikey"),
                ("output", "json"),
                ("apikey", &full),
            ]))
            .await;
        let api = rotated(&by_form, "apikey");
        serve.forget_keys();
        assert_eq!(serve.key("nzb_key"), nzb);
        assert_eq!(serve.key("api_key"), api);
    }
}

mod what_a_rotation_does {
    use super::*;

    #[tokio::test]
    async fn the_full_key_is_replaced_the_answer_opens_the_api_and_the_old_one_does_not() {
        let serve = start_with("keys-full", COMMENTED, 0, false).await;
        let [old_full, old_nzb, old_feed] = all_keys(&serve);
        assert!(opens(&serve, &old_full).await);

        let response = call(&serve, "mode=config&name=set_apikey", &old_full).await;
        assert_eq!(response.header("pragma"), Some("no-cache"));
        let new = rotated(&response, "apikey");
        assert_ne!(new, old_full);

        let old = call(&serve, "mode=queue", &old_full).await;
        assert_eq!(
            (old.status, old.text().as_str()),
            (403, "API Key Incorrect")
        );
        assert!(opens(&serve, &new).await);

        serve.forget_keys();
        let [full, nzb, feed] = all_keys(&serve);
        assert_eq!(full, new, "the file has the answered key");
        assert_eq!((nzb, feed), (old_nzb, old_feed), "only the one key changed");
        let text = std::fs::read_to_string(&serve.config).unwrap();
        assert!(
            text.starts_with("# my notes, kept\n[web]\nlisten = "),
            "{text}"
        );
        assert!(text.contains("# the address") && text.contains("# keys come after"));
        assert!(!text.contains(&old_full));
        assert_eq!(support::serve::mode_of(&serve.config), 0o600);
        assert!(!serve.config.with_file_name("secrets.toml").exists());
    }

    #[tokio::test]
    async fn get_config_shows_the_new_key_to_the_new_key_and_the_full_key_still_reads_the_nzb_key()
    {
        let serve = start_with("keys-get-config", &config_text(""), 0, false).await;
        let old = serve.key("api_key");
        let new = rotated(
            &call(&serve, "mode=config&name=set_apikey", &old).await,
            "apikey",
        );
        let shown = call(&serve, "mode=get_config&section=misc&keyword=api_key", &new).await;
        assert_eq!(
            shown.json().get("config").get("misc").get("api_key").str(),
            new
        );
        let nzb = call(&serve, "mode=get_config&section=misc&keyword=nzb_key", &new).await;
        assert_eq!(
            nzb.json().get("config").get("misc").get("nzb_key").str(),
            serve.key("nzb_key")
        );
    }

    #[tokio::test]
    async fn the_nzb_key_is_replaced_and_the_full_key_goes_on_working() {
        let serve = start_with("keys-nzb", &config_text(""), 0, false).await;
        let [full, old_nzb, feed] = all_keys(&serve);
        let addurl = |key: String| {
            let serve = &serve;
            async move { call(serve, "mode=addurl", &key).await.status }
        };
        assert_eq!(addurl(old_nzb.clone()).await, 200);

        let new = rotated(
            &call(&serve, "mode=config&name=set_nzbkey", &full).await,
            "nzbkey",
        );
        assert_ne!(new, old_nzb);
        assert_eq!(addurl(old_nzb).await, 403, "the old NZB key is refused");
        assert_eq!(addurl(new.clone()).await, 200, "the new one adds");
        let level_one_only = call(&serve, "mode=queue", &new).await;
        assert_eq!(
            (level_one_only.status, level_one_only.text().as_str()),
            (403, "API Key Incorrect"),
            "and it is still level 1"
        );
        assert!(opens(&serve, &full).await);
        serve.forget_keys();
        assert_eq!(serve.key("nzb_key"), new);
        assert_eq!((serve.key("api_key"), serve.key("feed_key")), (full, feed));
    }

    #[tokio::test]
    async fn the_answer_in_xml_is_the_key_as_the_root() {
        let serve = start_with("keys-xml", &config_text(""), 0, false).await;
        let full = serve.key("api_key");
        let response = serve
            .get(&format!(
                "/api?mode=config&name=set_apikey&apikey={full}&output=xml"
            ))
            .await;
        assert_eq!(response.status, 200);
        assert_eq!(
            response.header("content-type"),
            Some("text/xml;charset=utf-8")
        );
        serve.forget_keys();
        let key = serve.key("api_key");
        assert_eq!(
            response.text(),
            format!("<?xml version=\"1.0\" encoding=\"UTF-8\" ?>\n<apikey>{key}</apikey>\n\n")
        );
    }

    #[tokio::test]
    async fn a_restart_keeps_the_new_key_and_the_old_one_stays_refused() {
        let mut serve = start_with("keys-restart", &config_text(""), 0, false).await;
        let old = serve.key("api_key");
        let new = rotated(
            &call(&serve, "mode=config&name=set_apikey", &old).await,
            "apikey",
        );
        assert!(serve.stop().await.success());
        serve.restart().await;
        assert!(opens(&serve, &new).await);
        assert!(!opens(&serve, &old).await);
        assert_eq!(serve.key("api_key"), new);
    }

    #[tokio::test]
    async fn the_imported_prowlarr_key_goes_on_working_when_the_full_key_is_rotated() {
        let imported = "ab".repeat(16);
        let serve = start_with(
            "keys-prowlarr",
            &config_text(&format!("prowlarr_api_key = \"{imported}\"\n")),
            0,
            false,
        )
        .await;
        let old = serve.key("api_key");
        rotated(
            &call(&serve, "mode=config&name=set_apikey", &old).await,
            "apikey",
        );
        assert!(opens(&serve, &imported).await);
        assert!(!opens(&serve, &old).await);
    }

    #[tokio::test]
    async fn fusenet_auth_still_asks_the_running_server_to_reload_with_the_new_key() {
        let serve = start_with("keys-then-cli", &config_text(""), 0, false).await;
        let [old_full, old_nzb, _] = all_keys(&serve);
        rotated(
            &call(&serve, "mode=config&name=set_apikey", &old_full).await,
            "apikey",
        );
        let output = fusenet(
            &[
                "auth",
                "rotate-key",
                "nzb",
                "--config",
                serve.config.to_str().unwrap(),
            ],
            None,
            &serve.scratch.root,
        );
        assert!(output.status.success());
        let said = String::from_utf8_lossy(&output.stderr).into_owned();
        assert!(!said.contains("no server is running"), "{said}");
        let printed = String::from_utf8_lossy(&output.stdout).trim().to_owned();
        let addurl = |key: &str| {
            let (serve, key) = (&serve, key.to_owned());
            async move { call(serve, "mode=addurl", &key).await.status }
        };
        assert_eq!(addurl(&old_nzb).await, 403);
        assert_eq!(
            addurl(&printed).await,
            200,
            "the running server took the change up"
        );
    }
}

mod every_session_ends {
    use super::*;

    #[tokio::test]
    async fn a_key_of_either_kind_ends_the_session_and_a_new_login_works() {
        for (name, answered) in [("set_apikey", "apikey"), ("set_nzbkey", "nzbkey")] {
            let serve = start_with("keys-sessions", &config_text(""), 0, true).await;
            let session = serve.send(&login(&serve)).await.session_cookie().unwrap();
            assert_eq!(
                serve.send(&Req::get("/").cookie(&session)).await.status,
                200
            );

            let full = serve.key("api_key");
            rotated(
                &call(&serve, &format!("mode=config&name={name}"), &full).await,
                answered,
            );
            assert!(
                is_login_redirect(&serve.send(&Req::get("/").cookie(&session)).await),
                "{name}: the session ended"
            );
            let again = serve.send(&login(&serve)).await;
            assert_eq!(again.status, 303, "{name}: the password still works");
            let fresh = again.session_cookie().unwrap();
            assert_eq!(serve.send(&Req::get("/").cookie(&fresh)).await.status, 200);
        }
    }
}

mod a_key_that_comes_from_outside_the_file {
    use super::*;

    async fn with_env_key(name: &str, verbose: u8) -> Serve {
        Serve::start(
            name,
            Opts {
                config: Some(config_text("api_key_env = \"FUSENET_TEST_API_KEY\"\n")),
                verbose,
                env: vec![("FUSENET_TEST_API_KEY".into(), ENV_KEY.into())],
                password: Some(PASSWORD),
                ..Opts::default()
            },
        )
        .await
    }

    #[tokio::test]
    async fn a_variable_that_is_set_refuses_it_and_changes_nothing() {
        let serve = with_env_key("keys-env", 1).await;
        let before = std::fs::read_to_string(&serve.config).unwrap();
        let (nzb, feed) = (serve.key("nzb_key"), serve.key("feed_key"));
        let response = call(&serve, "mode=config&name=set_apikey", ENV_KEY).await;
        assert_eq!((response.status, response.text().as_str()), (200, PINNED));
        assert!(
            opens(&serve, ENV_KEY).await,
            "the key is still the variable's"
        );
        assert_eq!(std::fs::read_to_string(&serve.config).unwrap(), before);
        assert!(!serve.config.with_file_name("secrets.toml").exists());
        serve.forget_keys();
        assert_eq!((serve.key("nzb_key"), serve.key("feed_key")), (nzb, feed));

        let log = serve.log();
        assert!(
            log.contains("FUSENET_TEST_API_KEY"),
            "the log says why: {log}"
        );
        assert!(!log.contains(ENV_KEY) && !serve.stderr_text().contains(ENV_KEY));
    }

    #[tokio::test]
    async fn a_refusal_leaves_the_sessions_alone() {
        let serve = with_env_key("keys-env-session", 0).await;
        let session = serve.send(&login(&serve)).await.session_cookie().unwrap();
        let refused = call(&serve, "mode=config&name=set_apikey", ENV_KEY).await;
        assert_eq!(refused.text(), PINNED);
        assert_eq!(
            serve.send(&Req::get("/").cookie(&session)).await.status,
            200
        );
    }

    #[tokio::test]
    async fn the_other_keys_of_that_file_still_rotate() {
        let serve = with_env_key("keys-env-others", 0).await;
        let old = serve.key("nzb_key");
        let new = rotated(
            &call(&serve, "mode=config&name=set_nzbkey", ENV_KEY).await,
            "nzbkey",
        );
        assert_ne!(new, old);
        assert!(opens(&serve, ENV_KEY).await);
    }

    #[tokio::test]
    async fn a_variable_that_is_not_set_leaves_the_key_in_secrets_toml_and_it_rotates_there() {
        let serve = start_with(
            "keys-env-unset",
            &config_text("api_key_env = \"FUSENET_TEST_API_KEY\"\n"),
            0,
            false,
        )
        .await;
        let secrets = serve.config.with_file_name("secrets.toml");
        let config = std::fs::read_to_string(&serve.config).unwrap();
        let old = serve.key("api_key");
        assert!(std::fs::read_to_string(&secrets).unwrap().contains(&old));

        let new = rotated(
            &call(&serve, "mode=config&name=set_apikey", &old).await,
            "apikey",
        );
        let kept = std::fs::read_to_string(&secrets).unwrap();
        assert!(kept.contains(&new) && !kept.contains(&old), "{kept}");
        assert_eq!(
            std::fs::read_to_string(&serve.config).unwrap(),
            config,
            "config.toml was not written"
        );
        assert_eq!(support::serve::mode_of(&secrets), 0o600);
        assert!(opens(&serve, &new).await && !opens(&serve, &old).await);
    }

    #[tokio::test]
    async fn a_file_that_comes_to_hold_the_key_after_the_start_refuses_it_too() {
        let serve = start_with(
            "keys-file",
            &config_text("api_key_file = \"api.key\"\n"),
            0,
            false,
        )
        .await;
        let generated = serve.key("api_key");
        std::fs::write(serve.data_dir().join("api.key"), format!("{ENV_KEY}\n")).unwrap();
        assert_eq!(serve.reload().await.status, 200);
        assert!(opens(&serve, ENV_KEY).await, "the file now holds the key");
        assert!(!opens(&serve, &generated).await);

        let response = call(&serve, "mode=config&name=set_apikey", ENV_KEY).await;
        assert_eq!((response.status, response.text().as_str()), (200, PINNED));
        assert!(opens(&serve, ENV_KEY).await);
    }
}

mod what_never_reaches_a_log {
    use super::*;

    #[tokio::test]
    async fn neither_the_old_nor_the_new_keys_are_in_the_log_or_the_output() {
        let serve = start_with("keys-log", &config_text(""), 2, false).await;
        let before = all_keys(&serve);
        let first = rotated(
            &call(&serve, "mode=config&name=set_apikey", &before[0]).await,
            "apikey",
        );
        let second = rotated(
            &call(&serve, "mode=config&name=set_nzbkey", &first).await,
            "nzbkey",
        );
        // The new keys are used, wrongly and rightly, so every line they could be in is written.
        assert!(opens(&serve, &first).await);
        assert!(!opens(&serve, &before[0]).await);
        let bad = call(&serve, "mode=queue", &second).await;
        assert_eq!(bad.status, 403);
        serve
            .send(&Req::get("/api?mode=queue&output=json").header("X-Api-Key", &first))
            .await;
        serve
            .send(
                &Req::get("/native/v1/status").header("Authorization", &format!("Bearer {first}")),
            )
            .await;
        let post = serve
            .send(&Req::post("/api").form(&[("mode", "queue"), ("apikey", &first)]))
            .await;
        assert_eq!(post.status, 200);

        // A request is logged after it is answered.
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        let everything = format!(
            "{}\n{}\n{}",
            serve.log(),
            serve.stdout_text(),
            serve.stderr_text()
        );
        assert!(
            everything.contains("mode=config&name=set_apikey"),
            "the requests were logged:\n{everything}"
        );
        assert!(everything.contains("apikey=***"), "{everything}");
        for key in before.iter().chain([&first, &second]) {
            assert!(!everything.contains(key.as_str()), "{key} is in the log");
        }
    }
}

mod thirty_at_once {
    use super::*;

    #[tokio::test(flavor = "multi_thread")]
    async fn leave_one_working_key_and_every_answer_was_the_key_at_its_moment() {
        let serve = start_with("keys-thirty", &config_text(""), 0, false).await;
        let old = serve.key("api_key");
        let serve = std::sync::Arc::new(serve);
        let mut tasks = Vec::new();
        for _ in 0..30 {
            let (serve, old) = (std::sync::Arc::clone(&serve), old.clone());
            tasks.push(tokio::spawn(async move {
                call(&serve, "mode=config&name=set_apikey", &old).await
            }));
        }
        let mut answered = Vec::new();
        let mut late = 0;
        for task in tasks {
            let response = task.await.unwrap();
            match response.status {
                200 => answered.push(rotated(&response, "apikey")),
                // Asked after another rotation had made the old key a wrong one.
                403 => {
                    assert_eq!(response.text(), "API Key Incorrect");
                    late += 1;
                }
                other => panic!("{other}: {}", response.text()),
            }
        }
        assert!(!answered.is_empty(), "the first request always lands");
        assert_eq!(answered.len() + late, 30);
        let mut distinct = answered.clone();
        distinct.sort();
        distinct.dedup();
        assert_eq!(distinct.len(), answered.len(), "a key of its own for each");

        let mut working = Vec::new();
        for key in &answered {
            if opens(&serve, key).await {
                working.push(key.clone());
            }
        }
        assert_eq!(working.len(), 1, "{working:?} of {answered:?}");
        assert!(!opens(&serve, &old).await);
        serve.forget_keys();
        assert_eq!(
            serve.key("api_key"),
            working[0],
            "and it is the one in the file"
        );
    }
}
